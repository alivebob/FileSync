#[path = "phone.rs"]
pub mod phone;
#[path = "recovery.rs"]
pub(crate) mod recovery;
use super::wpd::{self, Com, Device, Entry};
use super::*;
use recovery::{Gone, Offline, Recovery};
use std::{
    cell::RefCell,
    collections::HashMap,
    io::{Seek, SeekFrom},
};
pub fn is(p: &str) -> bool {
    p.starts_with("mtp://")
}
fn device_key(id: &str) -> String {
    blake3::hash(id.to_lowercase().as_bytes())
        .to_hex()
        .to_string()
}
fn uri(d: &Entry) -> String {
    format!(
        "mtp://{}/{}",
        device_key(&d.id),
        d.name.replace(['/', '\\'], "_")
    )
}
fn valid(s: &str) -> Result<()> {
    ensure!(
        !s.is_empty()
            && !s.ends_with(['.', ' '])
            && !s.contains(['\\', '/', ':', '\0', '*', '?', '"', '<', '>', '|'])
            && !s.chars().any(|c| c.is_control()),
        "지원하지 않는 파일명 · {s}"
    );
    let base = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    ensure!(
        !matches!(
            base.as_str(),
            "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
        ) && !(base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit()),
        "예약된 이름 · {s}"
    );
    Ok(())
}
fn parse(path: &str) -> Result<(&str, Vec<&str>)> {
    let mut parts = path
        .strip_prefix("mtp://")
        .context("휴대폰 주소 오류")?
        .split('/');
    let key = parts.next().context("장치 ID 누락")?;
    ensure!(
        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()) && parts.next().is_some(),
        "잘못된 장치 주소"
    );
    let folders: Vec<_> = parts.collect();
    for part in &folders {
        valid(part)?;
    }
    Ok((key, folders))
}
fn shell(items: &[Entry], devices: &[Entry]) -> Result<String> {
    // Match a shell ancestor to the exact WPD interface. A friendly name alone
    // cannot identify two phones of the same model.
    for (i, item) in items.iter().enumerate().rev() {
        let shell = item.id.trim_end_matches('\\').to_lowercase();
        for d in devices {
            if shell.ends_with(&d.id.to_lowercase()) {
                let mut path = uri(d);
                for f in items[..i].iter().rev() {
                    valid(&f.name)?;
                    path.push('/');
                    path.push_str(&f.name);
                }
                return Ok(path);
            }
        }
    }
    anyhow::bail!(
        "이 위치는 일반 폴더 또는 연결된 휴대용 장치가 아닙니다. 휴대폰 버튼에서 다시 선택하세요."
    )
}
pub fn pick(hwnd: usize) -> Result<Option<String>> {
    let items = wpd::pick(hwnd)?;
    let Some(first) = items.first() else {
        return Ok(None);
    };
    if !first.folder {
        return Ok(Some(first.id.clone()));
    }
    let _com = Com::init(false)?;
    Ok(Some(shell(&items, &wpd::list()?)?))
}
pub fn browse(path: &str) -> Result<Vec<(String, String, Option<phone::Profile>)>> {
    let _com = Com::init(false)?;
    if path.is_empty() {
        return Ok(wpd::list()?
            .iter()
            .map(|d| (d.name.clone(), uri(d), Some(phone::detect(d, None))))
            .collect());
    }
    let remote = Remote::open(path, false, false)?;
    let mut result = vec![];
    for f in supported(remote.listing("", &remote.root, false)?) {
        if f.folder {
            result.push((f.name.clone(), format!("{path}/{}", f.name), None))
        }
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}
pub fn inspect(path: &str, source: bool) -> Result<[u64; 6]> {
    let _com = Com::init(false)?;
    let r = Remote::open(path, false, false)?;
    let mut bins = [0; 6];
    r.walk(false, source, &mut |key, _| {
        bins[crate::filter::kind(Path::new(key)).trailing_zeros() as usize] += 1;
        Ok(())
    })?;
    if bins.iter().all(|n| *n == 0) {
        if let Some((path, reason)) = r.recovery.problems.borrow().first() {
            anyhow::bail!("[소스 탐색] {path} · {reason}")
        }
    }
    Ok(bins)
}

// WPD stays on its COM thread. Hand off only the staged PC file and
// metadata to a single publisher to preserve name collision ordering.
struct Received {
    temp: NamedTempFile,
    entry: Entry,
    digest: blake3::Hash,
}
impl Received {
    fn publish(self, dst: &Path, mode: u8) -> TransferResult {
        let path = dst.join(&self.entry.name);
        self.publish_once(dst, mode)
            .with_context(|| format!("[타겟 저장 / 검증] {}", path.display()))
    }
    fn publish_once(self, dst: &Path, mode: u8) -> TransferResult {
        check()?;
        let Self {
            temp,
            entry: e,
            digest,
        } = self;
        let modified = filetime(e.stamp).unwrap_or_else(SystemTime::now);
        let fallback: DateTime<Local> = if mode == 1 {
            filetime(e.created).unwrap_or(modified)
        } else {
            modified
        }
        .into();
        let date = if mode == 2 {
            crate::capture::captured(temp.path())
        } else {
            None
        }
        .unwrap_or_else(|| fallback.date_naive());
        let (out, duplicate) = destination(&e.name, dst, date, e.size, || Ok(digest))?;
        let label = out.to_string_lossy().into_owned();
        if let Some(existing) = duplicate {
            return Ok((2, label, existing));
        }
        temp.as_file().set_modified(modified)?;
        temp.as_file().sync_all()?;
        ensure!(hash(temp.reopen()?)? == digest, "복사본 검증 실패");
        check()?;
        temp.persist_noclobber(&out)
            .map_err(|e| e.error)
            .with_context(|| format!("[저장 완료 처리] {}", out.display()))?;
        state().bytes += e.size;
        Ok((1, label, digest.to_string()))
    }
}
impl Remote {
    fn receive(&self, file: &PendingFile, dst: &Path) -> Result<Received> {
        self.retry(&file.key, "원본 조회 / 수신", true, || {
            self.receive_once(file, dst)
        })
    }
    fn receive_once(&self, file: &PendingFile, dst: &Path) -> Result<Received> {
        let e = self.required(&file.key)?;
        ensure!(
            !e.folder && e.size == file.size && file.modified == Some(e.stamp),
            "소스가 변경되었습니다. 소스 업데이트 후 진행하세요"
        );
        let suffix = Path::new(&e.name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let temp = tempfile::Builder::new()
            .prefix(".filesync-")
            .suffix(&format!(".{suffix}"))
            .tempfile_in(dst)?;
        let result = self
            .device
            .receive(&e.id, temp.as_file())
            .context("[휴대폰 데이터 읽기]");
        let digest = if self.apple {
            result
                .context("iPhone 원본 접근 실패 · 잠금 해제와 iCloud 원본 다운로드를 확인하세요")?
        } else {
            result?
        };
        ensure!(
            temp.as_file().metadata()?.len() == e.size,
            "휴대폰 파일 크기 불일치 · 원본 유지 설정을 확인하세요"
        );
        Ok(Received {
            temp,
            entry: e,
            digest,
        })
    }
}
impl Route {
    pub fn inbound(&self) -> bool {
        self.src.is_some() && self.dst.is_none()
    }
    pub fn transfers(&self, v: &View, group: &[PendingFile]) -> Vec<(i64, TransferResult)> {
        let first = &group[0];
        if !self.inbound() {
            return vec![(first.id, self.transfer(v, first))];
        }
        let phone = self.src.as_ref().unwrap();
        let dst = &self.b;
        if group.len() == 1 {
            return vec![(
                first.id,
                phone
                    .receive(first, dst)
                    .and_then(|r| r.publish(dst, v.created)),
            )];
        }
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel::<(i64, Result<Received>)>(0);
            let worker = scope.spawn(move || {
                let mut results = Vec::new();
                for (id, received) in rx {
                    let result = received.and_then(|r| r.publish(dst, v.created));
                    let failed = result.is_err();
                    results.push((id, result));
                    if failed {
                        break;
                    }
                }
                results
            });
            for f in group {
                state().file = f.key.clone();
                let received = phone.receive(f, dst);
                let failed = received.is_err();
                if tx.send((f.id, received)).is_err() || failed {
                    break;
                }
            }
            drop(tx);
            worker
                .join()
                .unwrap_or_else(|_| vec![(first.id, Err(anyhow::anyhow!("휴대폰 복사 처리 실패")))])
        })
    }
}

struct Remote {
    recovery: Recovery,
    scanned: RefCell<HashMap<String, Entry>>,
    parents: RefCell<HashMap<String, String>>,
    apple: bool,
    device: Box<dyn wpd::Transport>,
    root: String,
    // Only keep the two parent folders and most recent directory index.
    cache: RefCell<HashMap<String, HashMap<String, Entry>>>,
    capture: RefCell<Option<chrono::NaiveDate>>,
}
// Ignore unrepresentable entries only during enumeration. Explicit paths
// and destination names still have to pass strict validation.
fn supported(rows: Vec<Entry>) -> impl Iterator<Item = Entry> {
    rows.into_iter().filter(|entry| valid(&entry.name).is_ok())
}
fn index(rows: Vec<Entry>) -> Result<HashMap<String, Entry>> {
    let mut map = HashMap::new();
    for f in supported(rows) {
        let name = f.name.to_lowercase();
        ensure!(
            map.insert(name.clone(), f).is_none(),
            "장치에 이름이 같은 항목이 여러 개 있습니다 · {name}"
        );
    }
    Ok(map)
}
impl Remote {
    fn open(path: &str, write: bool, control: bool) -> Result<Self> {
        recovery::opening(path, control, || Self::open_once(path, write, control))
    }
    fn open_once(path: &str, write: bool, control: bool) -> Result<Self> {
        let (_, parts) = parse(path)?;
        let entry = phone::lookup(path)?;
        let reader = Device::open(&entry.id, false)?;
        let profile = phone::detect(&entry, Some(&reader));
        let apple = matches!(profile.platform, "iPhone" | "iPad");
        let device: Box<dyn wpd::Transport> = if write {
            profile.require_target()?;
            drop(reader);
            Box::new(Device::open(&entry.id, true)?)
        } else {
            Box::new(reader)
        };
        let mut root = "DEVICE".to_string();
        for name in parts {
            let entries = index(
                device
                    .enumerate(&root, control)?
                    .0
                    .into_iter()
                    .filter(|e| e.folder)
                    .collect(),
            )?;
            root = entries
                .get(&name.to_lowercase())
                .filter(|d| d.folder)
                .with_context(|| format!("휴대폰 폴더를 찾지 못했습니다 · {name}"))?
                .id
                .clone();
        }
        Ok(Self {
            recovery: Recovery {
                path: path.into(),
                ..Default::default()
            },
            scanned: Default::default(),
            parents: Default::default(),
            apple,
            device,
            root,
            cache: Default::default(),
            capture: Default::default(),
        })
    }
    fn walk(
        &self,
        control: bool,
        source: bool,
        f: &mut dyn FnMut(&str, &Entry) -> Result<()>,
    ) -> Result<()> {
        self.recovery.problems.borrow_mut().clear();
        let mut todo = vec![(String::new(), self.root_id())];
        let mut visited = std::collections::HashSet::new();
        while let Some((prefix, id)) = todo.pop() {
            ensure!(visited.insert(id.clone()), "순환 폴더 감지");
            let entries = match self.listing(&prefix, &id, control) {
                Ok(rows) => rows,
                Err(e) if e.is::<Gone>() => continue,
                Err(e)
                    if !prefix.is_empty() && !e.is::<Offline>() && e.is::<wpd::DeviceError>() =>
                {
                    self.recovery
                        .problems
                        .borrow_mut()
                        .push((prefix.clone(), format!("{e:#}")));
                    continue;
                }
                Err(e) => return Err(e),
            };
            if id == "DEVICE" {
                ensure!(
                    !entries.is_empty(),
                    "휴대폰 잠금을 풀고 파일 전송 또는 이 컴퓨터 신뢰를 선택하세요"
                );
            }
            for e in supported(entries) {
                if control {
                    check()?;
                }
                if source && e.folder && crate::filter::excluded_dir(&e.name) {
                    continue;
                }
                let key = format!("{}{}", prefix, e.name);
                if e.folder {
                    todo.push((format!("{key}\\"), e.id))
                } else if !source || !crate::filter::excluded_size(e.size) {
                    f(&key, &e)?;
                }
            }
        }
        Ok(())
    }
    fn child(&self, parent: &str, name: &str) -> Result<Option<Entry>> {
        self.child_control(parent, name, true)
    }
    fn child_control(&self, parent: &str, name: &str, control: bool) -> Result<Option<Entry>> {
        valid(name)?;
        let mut cache = self.cache.borrow_mut();
        if !cache.contains_key(parent) {
            if cache.len() >= 4 {
                cache.clear();
            }
            let (items, errors) = self.device.enumerate(parent, control)?;
            if let Some((failed, hr)) = errors.first() {
                let map = index(items)?;
                if let Some(e) = map.get(&name.to_lowercase()) {
                    return Ok(Some(e.clone()));
                }
                return Err(wpd::DeviceError(*hr))
                    .with_context(|| format!("[항목 정보 조회] {failed}"));
            }
            cache.insert(parent.into(), index(items)?);
        }
        Ok(cache[parent].get(&name.to_lowercase()).cloned())
    }
    fn find(&self, key: &str) -> Result<Option<Entry>> {
        self.find_control(key, true)
    }
    fn find_control(&self, key: &str, control: bool) -> Result<Option<Entry>> {
        if let Some(e) = self.scanned.borrow().get(key) {
            return Ok(Some(e.clone()));
        }
        if let Some((dir, name)) = key.rsplit_once('\\') {
            if let Some(parent) = self.parents.borrow().get(dir) {
                return self.child_control(parent, name, control);
            }
        }
        let mut parent = self.root_id();
        let mut parts = key.split('\\').peekable();
        while let Some(name) = parts.next() {
            let Some(e) = self.child_control(&parent, name, control)? else {
                return Ok(None);
            };
            if parts.peek().is_none() {
                if let Some((dir, _)) = key.rsplit_once('\\') {
                    self.parents.borrow_mut().insert(dir.into(), parent);
                }
                return Ok(Some(e));
            }
            ensure!(e.folder, "장치 경로가 폴더가 아닙니다");
            parent = e.id;
        }
        Ok(None)
    }
    fn create(&self, parent: &str, name: &str, file: Option<&File>, size: u64) -> Result<Entry> {
        valid(name)?;
        ensure!(
            self.child(parent, name)?.is_none(),
            "동일한 이름이 이미 존재합니다"
        );
        let res = self.device.create(parent, name, file, size);
        let mut cache = self.cache.borrow_mut();
        match res {
            Ok(mut e) => {
                e.size = size;
                cache
                    .entry(parent.into())
                    .or_default()
                    .insert(name.to_lowercase(), e.clone());
                Ok(e)
            }
            Err(err) => {
                cache.remove(parent);
                Err(err)
            }
        }
    }
    fn download(&self, e: &Entry) -> Result<NamedTempFile> {
        ensure!(!e.folder, "파일 대신 폴더가 있습니다");
        let suffix = Path::new(&e.name)
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("");
        let mut tmp = tempfile::Builder::new()
            .suffix(&format!(".{suffix}"))
            .tempfile()?;
        let result = self.device.download(&e.id, tmp.as_file());
        if self.apple {
            result.context("iPhone에서 원본을 읽지 못했습니다. 잠금 및 신뢰 설정을 확인하고 iCloud 사진 사용 시 원본을 기기에 다운로드하세요.")?;
            ensure!(tmp.as_file().metadata()?.len()==e.size,"iPhone 전송 크기가 다릅니다. 기기에 원본을 다운로드하고 사진 전송 설정에서 원본 유지를 선택하세요.");
        } else {
            result?;
        }
        ensure!(
            tmp.as_file().metadata()?.len() == e.size,
            "장치 파일 크기 불일치"
        );
        tmp.seek(SeekFrom::Start(0))?;
        Ok(tmp)
    }
    fn digest(&self, e: &Entry) -> Result<blake3::Hash> {
        hash(self.download(e)?)
    }
}
fn filetime(t: u64) -> Option<SystemTime> {
    if t == 0 {
        return None;
    }
    let base = SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(11644473600))?;
    base.checked_add(Duration::new(t / 10000000, (t % 10000000) as u32 * 100))
}
struct Phone<'a>(&'a Remote, u8, u8);
impl Source for Phone<'_> {
    fn scan_problems(&self) -> Vec<(String, String)> {
        self.0.recovery.problems.take()
    }
    fn captured(&self, _: &str) -> Option<chrono::NaiveDate> {
        *self.0.capture.borrow()
    }
    fn scan(&self, f: &mut dyn FnMut(String, u64, u64) -> Result<()>) -> Result<()> {
        self.0.recovery.missing.borrow_mut().clear();
        self.0.scanned.borrow_mut().clear();
        self.0.walk(true, true, &mut |key, e| {
            if crate::filter::kind(Path::new(key)) & self.1 != 0 {
                f(key.into(), e.size, e.stamp)?;
                // Session-local only: WPD object IDs are invalid after a reconnect.
                let mut map = self.0.scanned.borrow_mut();
                if map.len() < 100_000 {
                    map.insert(key.into(), e.clone());
                }
            }
            Ok(())
        })
    }
    fn open(&self, key: &str) -> Result<Media> {
        let e = self
            .0
            .find(key)?
            .context("휴대폰 원본을 찾을 수 없습니다")?;
        let tmp = self.0.retry(key, "원본 다운로드", true, || {
            self.0.download(&self.0.required(key)?)
        })?;
        if self.2 == 2 {
            *self.0.capture.borrow_mut() = crate::capture::captured(tmp.path());
        }
        let modified = filetime(e.stamp).unwrap_or_else(SystemTime::now);
        Ok(Media {
            reader: Box::new(tmp),
            size: e.size,
            modified,
            created: filetime(e.created).or(Some(modified)),
        })
    }
}

fn upload(dst: &Remote, source: &dyn Source, key: &str, date: u8) -> TransferResult {
    let mut media = source.open(key)?;
    let date = media_date(source, key, &media, date)?;
    let year = date.format("%Y").to_string();
    let month = date.format("%m").to_string();
    let mut parent = dst.root_id();
    for name in [&year, &month] {
        let folder = match dst.child(&parent, name)? {
            Some(e) => e,
            None => dst.create(&parent, name, None, 0)?,
        };
        ensure!(folder.folder, "날짜 폴더와 같은 이름의 파일이 있습니다");
        parent = folder.id;
    }
    let name = Path::new(key)
        .file_name()
        .and_then(|p| p.to_str())
        .context("파일명 오류")?;
    valid(name)?;
    let path = Path::new(name);
    let stem = path.file_stem().unwrap().to_string_lossy();
    let ext = path
        .extension()
        .map(|p| format!(".{}", p.to_string_lossy()))
        .unwrap_or_default();
    // Freeze the exact source bytes before starting the non-atomic WPD write.
    let mut spool = tempfile::tempfile()?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0; 256 * 1024];
    loop {
        check()?;
        let n = media.reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        spool.write_all(&buf[..n])?;
        h.update(&buf[..n]);
    }
    ensure!(
        spool.stream_position()? == media.size,
        "원본 크기가 변경됐습니다"
    );
    drop(media.reader);
    spool.rewind()?;
    let digest = h.finalize();
    for i in 0u64.. {
        check()?;
        let candidate = if i == 0 {
            name.into()
        } else {
            format!("{stem} ({i}){ext}")
        };
        let label = format!("{year}\\{month}\\{candidate}");
        if let Some(e) = dst.child(&parent, &candidate)? {
            if !e.folder && e.size == media.size && dst.digest(&e)? == digest {
                return Ok((2, label, digest.to_string()));
            }
            continue;
        }
        let e = dst.create(&parent, &candidate, Some(&spool), media.size)?;
        drop(spool);
        ensure!(dst.digest(&e)? == digest, "휴대폰 복사본 내용 검증 실패");
        state().bytes += media.size;
        return Ok((1, label, digest.to_string()));
    }
    unreachable!()
}

pub(super) struct Route {
    src: Option<Remote>,
    dst: Option<Remote>,
    pub a: PathBuf,
    pub b: PathBuf,
    pub ids: String,
    local_id: Option<String>,
    _com: Com,
}
fn endpoint(path: &str, db: &Path, write: bool) -> Result<(Option<Remote>, PathBuf, String)> {
    if is(path) {
        let (id, parts) = parse(path)?;
        ensure!(
            !parts.is_empty(),
            "장치 아래의 저장소 또는 하위 폴더를 선택하세요"
        );
        Ok((
            Some(Remote::open(path, write, true)?),
            PathBuf::new(),
            format!("{id}/{}", parts.join("/")),
        ))
    } else {
        let p = Path::new(path);
        ensure!(
            p.is_dir() && !reparse(p)?,
            "로컬 폴더 연결 상태를 확인하세요"
        );
        let p = p.canonicalize()?;
        ensure!(
            !db.canonicalize()?
                .to_string_lossy()
                .to_lowercase()
                .starts_with(&format!(
                    "{}\\",
                    p.to_string_lossy().trim_end_matches('\\').to_lowercase()
                )),
            "앱 데이터가 포함된 폴더는 사용할 수 없습니다"
        );
        let id = identity(&p)?;
        Ok((None, p, id))
    }
}
impl Route {
    pub fn open(v: &View, path: &Path, mode: &str) -> Result<Self> {
        ensure!(!v.moving, "휴대폰은 복사만 지원합니다");
        let com = Com::init(false)?;
        if is(&v.src) && is(&v.dst) {
            let (a, _) = parse(&v.src)?;
            let (b, _) = parse(&v.dst)?;
            ensure!(a != b, "동일 휴대폰 장치 내부 복사는 지원하지 않습니다");
        }
        let (src, a, x) = endpoint(&v.src, path, false)?;
        let (dst, b, y) = endpoint(
            &v.dst,
            path,
            matches!(mode, "start" | "sync" | "resume" | "retry"),
        )?;
        Ok(Self {
            src,
            dst,
            a,
            b,
            local_id: if !is(&v.src) {
                Some(x.clone())
            } else if !is(&v.dst) {
                Some(y.clone())
            } else {
                None
            },
            ids: format!("wpd:{x}|{y}"),
            _com: com,
        })
    }
    pub fn source<'a>(&'a self, v: &View) -> Box<dyn Source + 'a> {
        match &self.src {
            Some(r) => Box::new(Phone(r, v.kinds, v.created)),
            None => Box::new(LocalSource(self.a.clone(), v.kinds)),
        }
    }
    pub fn count(&self) -> Result<u64> {
        if let Some(dst) = &self.dst {
            let mut n = 0;
            dst.walk(true, false, &mut |_, _| {
                n += 1;
                Ok(())
            })?;
            Ok(n)
        } else {
            count(&self.b, true)
        }
    }
    pub fn connected(&self) -> bool {
        self.local_id.as_ref().is_none_or(|id| {
            identity(if self.src.is_some() { &self.b } else { &self.a })
                .as_ref()
                .ok()
                == Some(id)
        })
    }
    fn transfer(&self, v: &View, file: &PendingFile) -> TransferResult {
        let dst = self.dst.as_ref().context("휴대폰 타겟 없음")?;
        dst.retry(&file.key, "휴대폰 저장 / 검증", true, || {
            let source = self.source(v);
            if let Some(r) = &self.src {
                let e = r.required(&file.key)?;
                ensure!(
                    e.size == file.size && file.modified == Some(e.stamp),
                    "소스가 변경되었습니다. 소스 업데이트 후 진행하세요"
                );
            }
            upload(
                self.dst.as_ref().context("휴대폰 타겟 없음")?,
                source.as_ref(),
                &file.key,
                v.created,
            )
        })
    }
    pub fn source_hash(&self, key: &str) -> Result<Option<blake3::Hash>> {
        let src = self.src.as_ref().context("휴대폰 소스 없음")?;
        src.retry(key, "기존 백업 원본 대조", true, || {
            src.find(key)?.map(|e| src.digest(&e)).transpose()
        })
    }
    pub fn verify(&self, key: &str, label: &str, size: u64, deep: bool) -> Result<bool> {
        let r = self.src.as_ref().or(self.dst.as_ref()).unwrap();
        r.retry(key, "백업 검증", true, || {
            self.verify_once(key, label, size, deep)
        })
    }
    fn verify_once(&self, key: &str, label: &str, size: u64, deep: bool) -> Result<bool> {
        let digest = if let Some(dst) = &self.dst {
            let e = dst.find(label)?.context("타겟 파일 없음")?;
            ensure!(!e.folder && e.size == size, "타겟 크기 불일치");
            if !deep {
                return Ok(true);
            }
            dst.digest(&e)?
        } else {
            let p = self.b.join(label);
            ensure!(
                p.is_file()
                    && !reparse(&p)?
                    && p.canonicalize()?.starts_with(&self.b)
                    && p.metadata()?.len() == size,
                "타겟 없음 또는 크기 불일치"
            );
            if !deep {
                return Ok(true);
            }
            hash(File::open(p)?)?
        };
        let original = if let Some(src) = &self.src {
            let Some(e) = src.find(key)? else {
                return Ok(false);
            };
            src.digest(&e)?
        } else {
            let p = self.a.join(key);
            if !p.try_exists()? {
                return Ok(false);
            }
            ensure!(
                !reparse(&p)? && p.canonicalize()?.starts_with(&self.a),
                "원본 경로 변경"
            );
            hash(File::open(p)?)?
        };
        ensure!(original == digest, "내용 불일치");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Sim(PathBuf);
    fn entry(path: &Path) -> Result<Entry> {
        let m = path.metadata()?;
        Ok(Entry {
            id: path.display().to_string(),
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            folder: m.is_dir(),
            size: m.len(),
            stamp: m.last_write_time(),
            created: m.creation_time(),
        })
    }
    impl wpd::Transport for Sim {
        fn read(&self, parent: &str, _: bool) -> Result<Vec<Entry>> {
            let path = Path::new(parent);
            ensure!(path.starts_with(&self.0), "outside");
            fs::read_dir(path)?.map(|p| entry(&p?.path())).collect()
        }
        fn download(&self, id: &str, mut f: &File) -> Result<()> {
            std::io::copy(&mut File::open(id)?, &mut f)?;
            Ok(())
        }
        fn create(&self, parent: &str, name: &str, file: Option<&File>, _: u64) -> Result<Entry> {
            let path = Path::new(parent).join(name);
            ensure!(path.starts_with(&self.0), "outside");
            if let Some(mut f) = file {
                std::io::copy(&mut f, &mut File::create_new(&path)?)?;
            } else {
                fs::create_dir(&path)?;
            }
            entry(&path)
        }
    }
    fn simulated(root: &Path) -> Remote {
        Remote {
            recovery: Recovery::default(),
            scanned: Default::default(),
            parents: Default::default(),
            apple: false,
            device: Box::new(Sim(root.into())),
            root: root.display().to_string(),
            cache: Default::default(),
            capture: Default::default(),
        }
    }
    #[test]
    fn enumerate_portable_devices() -> Result<()> {
        let v = browse("")?;
        println!("Connected WPD interfaces: {}", v.len());
        Ok(())
    }
    #[test]
    fn shell_and_names() -> Result<()> {
        let d = Entry {
            id: r"\\?\USB#test".into(),
            name: "Phone".into(),
            folder: true,
            size: 0,
            stamp: 0,
            created: 0,
        };
        let mut item = d.clone();
        item.id = format!("::{{abc}}\\{}", d.id.to_lowercase());
        let mut sd = item.clone();
        sd.name = "내장 저장소".into();
        sd.id.push_str("\\SID");
        let mut folder = sd.clone();
        folder.name = "DCIM".into();
        folder.id.push_str("\\DCIM");
        let path = shell(&[folder, sd, item], &[d.clone()])?;
        assert_eq!(parse(&path)?.1, vec!["내장 저장소", "DCIM"]);
        assert!(parse(&format!("{path}/..")).is_err());
        assert!(valid("COM1.jpg").is_err());
        assert!(valid("D:foo").is_err());
        assert!(index(vec![d.clone(), d]).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires a connected and unlocked USB phone"]
    fn connected_phone_storage() -> Result<()> {
        let list = browse("")?;
        ensure!(!list.is_empty(), "no devices");
        for (_, path, profile) in list {
            let info = profile.unwrap();
            println!("phone={info:?}");
            let restored = phone::describe(&path)?;
            assert_eq!(info.platform, restored.platform);
            let storage = browse(&path)?;
            println!("storage roots: {}", storage.len());
            ensure!(!storage.is_empty(), "no accessible storage");
        }
        Ok(())
    }
    #[test]
    fn iphone_live_photo_and_incremental_scan() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("phone");
        let album = src.join("DCIM/100APPLE");
        let dst = tmp.path().join("backup");
        fs::create_dir_all(&album)?;
        fs::create_dir(&dst)?;
        for name in [
            "IMG_0100.HEIC",
            "IMG_0100.MOV",
            "IMG_0101.JPG",
            "IMG_0102.MP4",
            "ignore.txt",
        ] {
            fs::write(album.join(name), name)?;
        }
        let mut remote = simulated(&src);
        remote.apple = true;
        let source = Phone(&remote, crate::filter::MEDIA, 2);
        let mut c = db(&tmp.path().join("test.sqlite"))?;
        let v = View {
            src: "mtp://fixture".into(),
            dst: dst.display().to_string(),
            kinds: 3,
            ..Default::default()
        };
        inc::refresh(&mut c, &source, &v, true)?;
        assert_eq!(state().added, 4);
        let target = dst.canonicalize()?;
        for f in pending(&c, false)? {
            let (_, out, _) = copy_planned(plan_file(&source, &f.key, &target, 2)?)?;
            assert_eq!(fs::read(&out)?, fs::read(src.join(&f.key))?);
            c.execute(
                "UPDATE files SET status=1,out=? WHERE id=?",
                params![out, f.id],
            )?;
        }
        assert_eq!(count(&target, false)?, 4);
        inc::refresh(&mut c, &source, &v, false)?;
        assert_eq!(state().total, 0);
        fs::write(album.join("IMG_0103.HEIC"), "new")?;
        inc::refresh(&mut c, &source, &v, false)?;
        assert_eq!(state().added, 1);
        fs::remove_file(album.join("IMG_0100.MOV"))?;
        let error = source.open(r"DCIM\100APPLE\IMG_0100.MOV").err().unwrap();
        assert!(format!("{error:#}").contains("iCloud"));
        *state() = View::default();
        Ok(())
    }
    #[test]
    fn skip_unsupported_phone_names() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        struct Mixed(Sim);
        impl wpd::Transport for Mixed {
            fn read(&self, parent: &str, control: bool) -> Result<Vec<Entry>> {
                let mut rows = self.0.read(parent, control)?;
                for (name, folder) in [
                    ("https:", true),
                    ("https:", true),
                    ("bad:photo.jpg", false),
                    ("NUL.mov", false),
                ] {
                    rows.insert(
                        0,
                        Entry {
                            id: "never-open".into(),
                            name: name.into(),
                            folder,
                            size: 0,
                            stamp: 0,
                            created: 0,
                        },
                    );
                }
                Ok(rows)
            }
            fn download(&self, id: &str, f: &File) -> Result<()> {
                self.0.download(id, f)
            }
            fn create(&self, _: &str, _: &str, _: Option<&File>, _: u64) -> Result<Entry> {
                unreachable!()
            }
        }
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("phone");
        fs::create_dir_all(root.join("DCIM"))?;
        fs::create_dir_all(root.join("DCIM/.Thumbnails/nested"))?;
        fs::write(root.join("DCIM/.Thumbnails/nested/skip.jpg"), "preview")?;
        fs::write(root.join("DCIM/photo.jpg"), "image")?;
        fs::write(root.join("video.mov"), "movie")?;
        let mut remote = simulated(&root);
        remote.device = Box::new(Mixed(Sim(root)));
        let mut count = 0;
        remote.walk(false, true, &mut |_, _| {
            count += 1;
            Ok(())
        })?;
        assert_eq!(count, 2);
        let phone = Phone(&remote, crate::filter::MEDIA, 0);
        let mut keys = vec![];
        phone.scan(&mut |k, _, _| {
            keys.push(k);
            Ok(())
        })?;
        keys.sort();
        assert_eq!(keys, [r"DCIM\photo.jpg", "video.mov"]);
        let dst = tmp.path().join("backup");
        fs::create_dir(&dst)?;
        for k in keys {
            let (_, path, _) = copy_planned(plan_file(&phone, &k, &dst.canonicalize()?, 0)?)?;
            assert!(Path::new(&path).is_file());
        }
        assert!(remote.find("https:").is_err());
        Ok(())
    }
    #[test]

    fn inbound_pipeline_preserves_both_versions_and_skips_duplicates() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("phone");
        let dir = tmp.path().join("pc");
        fs::create_dir(&dir)?;
        for (name, bytes) in [("a", "abc"), ("b", "xyz"), ("c", "xyz")] {
            let folder = root.join(name);
            fs::create_dir_all(&folder)?;
            fs::write(folder.join("same.jpg"), bytes)?;
        }
        let dst = dir.canonicalize()?;
        let route = Route {
            src: Some(simulated(&root)),
            dst: None,
            a: PathBuf::new(),
            b: dst.clone(),
            ids: String::new(),
            local_id: Some(identity(&dst)?),
            _com: Com::init(false)?,
        };
        let v = View {
            kinds: 3,
            ..Default::default()
        };
        let mut group = vec![];
        route.source(&v).scan(&mut |key, size, stamp| {
            group.push(PendingFile {
                id: group.len() as i64,
                key,
                size,
                modified: Some(stamp),
            });
            Ok(())
        })?;
        group.sort_by_key(|f| f.key.clone());
        let results = route.transfers(&v, &group);
        assert_eq!(results.len(), 3);
        for ((_, out), expected) in results.into_iter().zip([1, 1, 2]) {
            let (status, path, digest) = out?;
            assert_eq!(status, expected);
            assert_eq!(hash(File::open(path)?)?.to_string(), digest);
        }
        assert_eq!(count(&dst, false)?, 2);
        assert_eq!(state().bytes, 6);
        assert_eq!(count(&root, false)?, 3);
        state().stopping = true;
        let paused = route.transfers(&v, &group);
        *state() = View::default();
        assert!(paused[0].1.is_err());
        assert_eq!(count(&dst, false)?, 2);
        for (_, out) in route.transfers(&v, &group) {
            assert_eq!(out?.0, 2);
        }
        Ok(())
    }
    #[test]
    fn phone_size_boundary() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        *state() = View::default();
        let temp = tempfile::tempdir()?;
        for n in [10239, 10240, 10241] {
            File::create(temp.path().join(format!("{n}.jpg")))?.set_len(n)?;
        }
        let remote = simulated(temp.path());
        let mut sizes = vec![];
        Phone(&remote, 63, 0).scan(&mut |_, size, _| {
            sizes.push(size);
            Ok(())
        })?;
        assert_eq!(sizes, vec![10241]);
        Ok(())
    }
    #[test]
    fn simulated_backup() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let phone = tmp.path().join("phone");
        for dir in [&src, &dst, &phone] {
            fs::create_dir(dir)?;
        }
        fs::write(src.join("사진.jpg"), "abc")?;
        let source = LocalSource(src.canonicalize()?, 3);
        let remote = simulated(&phone);
        let (status, label, _) = upload(&remote, &source, "사진.jpg", 0)?;
        assert_eq!(status, 1);
        assert_eq!(fs::read(phone.join(&label))?, b"abc");
        assert_eq!(upload(&remote, &source, "사진.jpg", 0)?.0, 2);
        fs::write(src.join("사진.jpg"), "xyz")?;
        assert_eq!(upload(&remote, &source, "사진.jpg", 0)?.0, 1);
        assert_eq!(fs::read(phone.join(&label))?, b"abc");
        let route = Route {
            src: None,
            dst: Some(simulated(&phone)),
            a: src.canonicalize()?,
            b: PathBuf::new(),
            ids: String::new(),
            local_id: None,
            _com: Com::init(false)?,
        };
        assert_eq!(route.count()?, 2);
        assert!(route.verify("사진.jpg", &label, 3, false)?);
        assert!(route.verify("사진.jpg", &label, 3, true).is_err());
        let remote = simulated(&phone);
        let from = Phone(&remote, 3, 2);
        let path = tmp.path().join("test.sqlite");
        let mut c = db(&path)?;
        let v = View {
            src: "mtp://test".into(),
            dst: dst.display().to_string(),
            kinds: 3,
            ..Default::default()
        };
        inc::refresh(&mut c, &from, &v, true)?;
        assert_eq!(state().added, 2);
        let b = dst.canonicalize()?;
        for f in pending(&c, false)? {
            let result = copy_planned(plan_file(&from, &f.key, &b, 2)?)?;
            assert_eq!(fs::read(result.1)?, fs::read(phone.join(&f.key))?);
            c.execute("UPDATE files SET status=1 WHERE id=?", [f.id])?;
        }
        inc::refresh(&mut c, &from, &v, false)?;
        assert_eq!(state().total, 0);
        fs::write(phone.join("new.mp4"), "video")?;
        fs::write(phone.join("skip.txt"), "doc")?;
        inc::refresh(&mut c, &from, &v, false)?;
        assert_eq!(state().added, 1);
        state().stopping = true;
        assert!(from.scan(&mut |_, _, _| Ok(())).is_err());
        *state() = View::default();
        Ok(())
    }
}

#[cfg(test)]
#[path = "galaxy.rs"]
mod galaxy;
