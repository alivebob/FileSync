use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Local};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tempfile::NamedTempFile;
use walkdir::WalkDir;

#[derive(Default, Clone, Serialize)]
pub struct View {
    pub src: String,
    pub dst: String,
    pub created: u8,
    pub kinds: u8,
    pub moving: bool,
    pub phase: String,
    pub message: String,
    pub total: u64,
    pub target: u64,
    pub copied: u64,
    pub skipped: u64,
    pub errors: u64,
    pub file: String,
    pub bytes: u64,
    pub seconds: f64,
    pub rate: f64,
    pub eta: f64,
    pub active: bool,
    pub paused: bool,
    pub stopping: bool,
}
pub static STATE: LazyLock<Mutex<View>> = LazyLock::new(Default::default);
fn state() -> std::sync::MutexGuard<'static, View> {
    STATE.lock().unwrap()
}
fn check() -> Result<()> {
    loop {
        let s = state();
        ensure!(!s.stopping, "사용자가 중지했습니다");
        if !s.paused {
            return Ok(());
        }
        drop(s);
        std::thread::sleep(Duration::from_millis(100))
    }
}
pub fn db(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(5))?;
    c.execute_batch("PRAGMA journal_mode=WAL;
 CREATE TABLE IF NOT EXISTS draft(slot INTEGER PRIMARY KEY,src,dst,created,total,target); CREATE TABLE IF NOT EXISTS job(src,dst,created,ready,target);
 CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY,path TEXT UNIQUE,size INTEGER,status INTEGER DEFAULT 0,error TEXT,out TEXT);
 CREATE TABLE IF NOT EXISTS pending_renames(id INTEGER PRIMARY KEY,dst TEXT,token TEXT); CREATE TABLE IF NOT EXISTS pending_moves(id INTEGER PRIMARY KEY,result,dst,digest);CREATE INDEX IF NOT EXISTS pending ON files(status,id);
 CREATE TABLE IF NOT EXISTS history(src,path,dst,out,hash,stamp,PRIMARY KEY(src,path,dst));")?;
    for table in ["job", "draft"] {
        if !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='moving')",
            [table],
            |r| r.get::<_, bool>(0),
        )? {
            c.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN moving INTEGER NOT NULL DEFAULT 0"
            ))?;
        }
        if !c.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?) WHERE name='kinds')",
            [table],
            |r| r.get::<_, bool>(0),
        )? {
            c.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN kinds INTEGER NOT NULL DEFAULT 63"
            ))?;
        }
    }
    Ok(c)
}
pub fn restore(c: &Connection) -> Result<View> {
    let mut s = View {
        created: 2,
        kinds: super::filter::MEDIA,
        ..Default::default()
    };
    if let Some((a, b, date, ready, n, kinds, moving)) = c
        .prepare("SELECT src,dst,created,ready,target,kinds,moving FROM job")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, bool>(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .next()
        .transpose()?
    {
        s.src = a;
        s.dst = b;
        s.created = date;
        s.kinds = kinds;
        s.moving = moving;
        s.target = n;
        for pair in c
            .prepare("SELECT status,count(*) FROM files GROUP BY status")?
            .query_map([], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, u64>(1)?)))?
        {
            let (k, n) = pair?;
            s.total += n;
            match k {
                1 => s.copied = n,
                2 => s.skipped = n,
                3 => s.errors = n,
                _ => {}
            }
        }
        s.phase = if ready && s.total == s.copied + s.skipped + s.errors {
            "완료"
        } else {
            "중지됨"
        }
        .into();
    }
    Ok(s)
}
fn reparse(p: &Path) -> Result<bool> {
    Ok(fs::symlink_metadata(p)?.file_attributes() & 0x400 != 0)
}
fn walk(root: &Path) -> impl Iterator<Item = Result<PathBuf>> {
    WalkDir::new(root)
        .follow_root_links(false)
        .into_iter()
        .filter_entry(|e| !reparse(e.path()).unwrap_or(false))
        .filter_map(|e| match e {
            Ok(e) if e.file_type().is_dir() => None,
            Ok(e) => Some(Ok(e.into_path())),
            Err(e) => Some(Err(e.into())),
        })
}
pub fn count(root: &Path, controlled: bool) -> Result<u64> {
    ensure!(root.is_dir() && !reparse(root)?, "일반 폴더를 선택하세요");
    let mut n = 0;
    for item in walk(root) {
        if controlled {
            check()?
        }
        item?;
        n += 1
    }
    Ok(n)
}
pub fn inspect_counts(root: &Path) -> Result<[u64; 6]> {
    ensure!(root.is_dir() && !reparse(root)?, "일반 폴더를 선택하세요");
    let mut bins = [0; 6];
    for item in walk(root) {
        bins[super::filter::kind(&item?).trailing_zeros() as usize] += 1;
    }
    Ok(bins)
}
trait Source {
    fn captured(&self, key: &str) -> Option<chrono::NaiveDate>;
    fn scan(&self, visit: &mut dyn FnMut(String, u64) -> Result<()>) -> Result<()>;
    fn open(&self, key: &str) -> Result<Media>;
}
struct Media {
    reader: Box<dyn Read>,
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
struct LocalSource(PathBuf, u8);
impl Source for LocalSource {
    fn captured(&self, key: &str) -> Option<chrono::NaiveDate> {
        super::capture::captured(&self.0.join(key))
    }
    fn scan(&self, visit: &mut dyn FnMut(String, u64) -> Result<()>) -> Result<()> {
        for p in walk(&self.0) {
            check()?;
            let p = p?;
            if super::filter::kind(&p) & self.1 == 0 {
                continue;
            }
            visit(
                p.strip_prefix(&self.0)?
                    .to_str()
                    .context("지원하지 않는 파일명")?
                    .into(),
                p.metadata().map(|m| m.len()).unwrap_or(0),
            )?;
        }
        Ok(())
    }
    fn open(&self, key: &str) -> Result<Media> {
        use std::os::windows::fs::OpenOptionsExt;
        let p = self.0.join(key);
        ensure!(
            !reparse(&p)? && p.canonicalize()?.starts_with(&self.0),
            "경로 변경 또는 링크"
        );
        let file = File::options().read(true).share_mode(1).open(p)?;
        let m = file.metadata()?;
        Ok(Media {
            reader: Box::new(file),
            size: m.len(),
            modified: m.modified()?,
            created: m.created().ok(),
        })
    }
}
fn hash(mut f: impl Read) -> Result<blake3::Hash> {
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0; 262144];
    loop {
        check()?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize())
}

fn plan_file(
    source: &dyn Source,
    key: &str,
    dst: &Path,
    created: u8,
) -> Result<(Media, PathBuf, Option<String>)> {
    let media = source.open(key)?;
    let fallback: DateTime<Local> = if created == 1 {
        media.created.context("생성일 없음")?
    } else {
        media.modified
    }
    .into();
    let date = if created == 2 {
        source.captured(key)
    } else {
        None
    }
    .unwrap_or_else(|| fallback.date_naive());
    let mut dir = dst.to_owned();
    for part in ["%Y", "%m"] {
        dir.push(date.format(part).to_string());
        if !dir.try_exists()? {
            fs::create_dir(&dir)?
        }
        ensure!(
            !reparse(&dir)? && dir.canonicalize()?.starts_with(dst),
            "대상 경로에 링크가 있습니다"
        );
    }
    let name = Path::new(key).file_name().context("파일명 없음")?;
    let base = Path::new(name);
    let ext = base
        .extension()
        .map(|v| format!(".{}", v.to_string_lossy()))
        .unwrap_or_default();
    let mut expected = None;
    for i in 0u64.. {
        check()?;
        let out = if i == 0 {
            dir.join(name)
        } else {
            dir.join(format!(
                "{} ({i}){ext}",
                base.file_stem().unwrap().to_string_lossy()
            ))
        };
        if out.try_exists()? {
            if reparse(&out)? || !out.is_file() || out.metadata()?.len() != media.size {
                continue;
            }
            if expected.is_none() {
                expected = Some(hash(source.open(key)?.reader)?)
            }
            let digest = hash(File::open(&out)?)?;
            if Some(digest) == expected {
                return Ok((media, out, Some(digest.to_string())));
            }
            continue;
        }
        return Ok((media, out, None));
    }
    unreachable!()
}
fn copy_planned(
    (mut media, out, duplicate): (Media, PathBuf, Option<String>),
) -> Result<(i32, String, String)> {
    let label = out.to_string_lossy().into_owned();
    if let Some(digest) = duplicate {
        return Ok((2, label, digest));
    }
    let mut temp = NamedTempFile::new_in(out.parent().context("저장 경로 없음")?)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0; 1024 * 1024];
    let mut written = 0;
    loop {
        check()?;
        let n = media.reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        temp.write_all(&buf[..n])?;
        written += n as u64;
        h.update(&buf[..n]);
        state().bytes += n as u64;
    }
    ensure!(written == media.size, "원본 크기 변경");
    temp.as_file().set_modified(media.modified)?;
    temp.as_file().sync_all()?;
    let digest = h.finalize();
    ensure!(hash(temp.reopen()?)? == digest, "복사본 검증 실패");
    check()?;
    temp.persist_noclobber(out).map_err(|e| e.error)?;
    Ok((1, label, digest.to_string()))
}

// Flags = 0: Windows must neither overwrite an existing entry nor emulate
// a cross-volume move with a copy. Only ERROR_NOT_SAME_DEVICE permits fallback.
fn rename_only(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    }
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let from = wide(src);
    let to = wide(dst);
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn native_move(c: &Connection, id: i64, src: &Path, out: &Path) -> Result<bool> {
    let token = identity(src)?;
    c.execute(
        "INSERT OR REPLACE INTO pending_renames VALUES(?,?,?)",
        params![id, out.to_str().context("타겟 파일명 오류")?, token],
    )?;
    check()?;
    ensure!(identity(src)? == token, "이동 전 원본 변경 감지");
    match rename_only(src, out) {
        Ok(()) => Ok(true),
        Err(e) => {
            c.execute("DELETE FROM pending_renames WHERE id=?", [id])?;
            if e.raw_os_error() == Some(17) {
                Ok(false)
            } else {
                Err(e.into())
            }
        }
    }
}

// An interrupted rename can be on either side of the Windows call. Never
// infer success from a missing source alone, or move a replacement file.
fn recover_rename(c: &Connection, id: i64, src: &Path, b: &Path) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    let Some((out, token)) = c
        .query_row(
            "SELECT dst,token FROM pending_renames WHERE id=?",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let dest = Path::new(&out);
    if dest.try_exists()?
        && !reparse(dest)?
        && dest.canonicalize()?.starts_with(b)
        && identity(dest)? == token
        && !src.try_exists()?
    {
        return Ok(Some(out));
    }
    ensure!(
        src.try_exists()? && !reparse(src)? && identity(src)? == token,
        "중단된 이동의 파일 식별자가 일치하지 않습니다"
    );
    c.execute("DELETE FROM pending_renames WHERE id=?", [id])?;
    Ok(None)
}

// Keep an open, non-writable destination until the verified source handle is closed.
// Never unlink a path after releasing its handle: another file could replace it.
// FileStreamInfo lists named data that the ordinary byte copy cannot retain.
fn check_streams(f: &File) -> Result<()> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle};
    extern "system" {
        fn GetFileInformationByHandleEx(
            h: *mut c_void,
            kind: i32,
            data: *mut c_void,
            size: u32,
        ) -> i32;
        fn GetVolumeInformationByHandleW(
            h: *mut c_void,
            name: *mut u16,
            n: u32,
            serial: *mut u32,
            max: *mut u32,
            flags: *mut u32,
            fs: *mut u16,
            m: u32,
        ) -> i32;
    }
    let h = f.as_raw_handle();
    let mut info = [0u64; 128];
    if unsafe { GetFileInformationByHandleEx(h, 7, info.as_mut_ptr().cast(), 1024) } != 0 {
        ensure!(
            info[0] as u32 == 0,
            "추가 데이터 스트림이 있어 원본을 유지했습니다"
        );
    } else {
        use std::ptr::null_mut;
        let mut flags = 0;
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                h,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        };
        ensure!(
            ok != 0 && flags & 0x40000 == 0,
            "추가 데이터 스트림 확인 실패 · 원본 유지"
        );
    }
    Ok(())
}
fn finish_move(a: &Path, b: &Path, key: &str, label: &str, digest: &str, ids: &str) -> Result<()> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    let rel = Path::new(key);
    ensure!(
        rel.components()
            .all(|part| matches!(part, std::path::Component::Normal(_))),
        "잘못된 원본 경로"
    );
    let src = a.join(rel);
    let dst = Path::new(label);
    ensure!(
        !reparse(dst)? && dst.canonicalize()?.starts_with(b),
        "타겟 경로 변경"
    );
    let verified = File::options().read(true).share_mode(1).open(dst)?;
    ensure!(
        hash(&verified)?.to_string() == digest,
        "타겟 검증 실패 · 원본 유지"
    );
    if !src.try_exists()? {
        ensure!(
            format!("{}-{}", identity(a)?, identity(b)?) == ids,
            "드라이브가 변경되었습니다"
        );
        return Ok(());
    }
    ensure!(
        !reparse(&src)? && src.canonicalize()?.starts_with(a),
        "원본 경로 변경"
    );
    const GENERIC_READ: u32 = 0x80000000;
    const DELETE: u32 = 0x10000;
    let original = File::options()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(1)
        .custom_flags(0x00200000)
        .open(&src)
        .context("원본 삭제 권한 또는 사용 상태 확인")?;
    ensure!(
        original.metadata()?.file_attributes() & 0x400 == 0
            && hash(&original)?.to_string() == digest,
        "원본 변경 감지 · 삭제하지 않았습니다"
    );
    check()?;
    ensure!(
        format!("{}-{}", identity(a)?, identity(b)?) == ids,
        "드라이브가 변경되었습니다"
    );
    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            file: *mut std::ffi::c_void,
            class: i32,
            info: *const u8,
            len: u32,
        ) -> i32;
    }
    // FILE_DISPOSITION_INFO contains a single BOOLEAN. FileDispositionInfo = 4.
    check_streams(&original)?;
    check()?;
    let delete: u8 = 1;
    if unsafe { SetFileInformationByHandle(original.as_raw_handle(), 4, &delete, 1) } == 0 {
        return Err(std::io::Error::last_os_error()).context("원본 삭제 실패");
    }
    drop(original);
    drop(verified);
    Ok(())
}

fn move_one(
    c: &mut Connection,
    id: i64,
    source: &LocalSource,
    key: &str,
    b: &Path,
    date: u8,
    ids: &str,
) -> Result<(i32, String, String)> {
    use rusqlite::OptionalExtension;
    let pending = c
        .query_row(
            "SELECT result,dst,digest FROM pending_moves WHERE id=?",
            [id],
            |r| {
                Ok((
                    r.get::<_, i32>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let result = if let Some(previous) = pending {
        previous
    } else {
        let src = source.0.join(key);
        if let Some(out) = recover_rename(c, id, &src, b)? {
            return Ok((1, out, String::new()));
        }
        let (media, out, duplicate) = plan_file(source, key, b, date)?;
        let result = if duplicate.is_some() {
            copy_planned((media, out, duplicate))?
        } else {
            // The normal read handle denies FILE_SHARE_DELETE. Release it before moving.
            drop(media);
            check()?;
            ensure!(
                !reparse(&src)? && src.canonicalize()?.starts_with(&source.0),
                "원본 경로 변경"
            );
            if native_move(c, id, &src, &out)? {
                state().target += 1;
                return Ok((1, out.to_string_lossy().into_owned(), String::new()));
            }
            copy_planned((source.open(key)?, out, None))?
        };
        // Commit the verified destination before attempting removal. A restart can
        // recover even if Windows closed the handle before the result was recorded.
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO pending_moves VALUES(?,?,?,?)",
            params![id, result.0, result.1, result.2],
        )?;
        if result.0 == 1 {
            tx.execute("UPDATE job SET target=target+1", [])?;
        }
        tx.commit()?;
        if result.0 == 1 {
            state().target += 1;
        }
        result
    };
    finish_move(&source.0, b, key, &result.1, &result.2, ids)?;
    Ok(result)
}

fn roots(a: &str, b: &str, dbpath: &Path) -> Result<(PathBuf, PathBuf)> {
    let a = Path::new(a);
    let b = Path::new(b);
    ensure!(
        a.is_dir() && b.is_dir() && !reparse(a)? && !reparse(b)?,
        "폴더 연결 상태를 확인하세요"
    );
    let a = a.canonicalize()?;
    let b = b.canonicalize()?;
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let x = lower(&a);
    let y = lower(&b);
    let z = lower(&dbpath.canonicalize()?);
    ensure!(
        !x.starts_with(&y) && !y.starts_with(&x) && !z.starts_with(&x) && !z.starts_with(&y),
        "두 폴더는 서로 분리하고 FileSync 데이터 폴더를 제외하세요"
    );
    Ok((a, b))
}

fn identity(p: &Path) -> Result<String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    extern "system" {
        fn GetFileInformationByHandle(handle: *mut std::ffi::c_void, info: *mut u32) -> i32;
    }
    let f = File::options()
        .read(true)
        .custom_flags(0x02000000)
        .open(p)?;
    // BY_HANDLE_FILE_INFORMATION consists of 13 DWORDs including three FILETIMEs.
    let mut info = [0u32; 13];
    if unsafe { GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(format!("{}:{}:{}", info[7], info[11], info[12]))
}
pub fn run(path: &Path, mode: &str) -> Result<()> {
    let mut c = db(path)?;
    let initial = state().clone();
    let (a, b) = roots(&initial.src, &initial.dst, path)?;
    let ids = format!("{}-{}", identity(&a)?, identity(&b)?);
    let source = LocalSource(a.clone(), initial.kinds);
    ensure!(
        (1..=super::filter::ALL).contains(&initial.kinds),
        "파일 종류를 선택하세요"
    );
    if mode == "start" {
        let t = c.transaction()?;
        t.execute_batch("DELETE FROM pending_renames;DELETE FROM pending_moves;DELETE FROM draft;DELETE FROM files;DELETE FROM job;CREATE TABLE IF NOT EXISTS roots(ids);DELETE FROM roots;")?;
        t.execute("INSERT INTO roots VALUES(?)", [&ids])?;
        t.execute(
            "INSERT INTO job(src,dst,created,ready,target,kinds,moving) VALUES(?,?,?,0,0,?,?)",
            params![
                initial.src,
                initial.dst,
                initial.created,
                initial.kinds,
                initial.moving
            ],
        )?;
        t.commit()?;
    } else {
        let saved: String = c.query_row("SELECT ids FROM roots", [], |r| r.get(0))?;
        ensure!(saved == ids, "이전 작업과 다른 폴더 또는 드라이브입니다");
    }
    let ready: bool = c.query_row("SELECT ready FROM job", [], |r| r.get(0))?;
    if !ready {
        let t = c.transaction()?;
        state().total = 0;
        {
            let mut insert = t.prepare("INSERT INTO files(path,size) VALUES(?,?)")?;
            source.scan(&mut |p, n| {
                insert.execute(params![p, n])?;
                state().total += 1;
                Ok(())
            })?;
        }
        t.execute("UPDATE job SET ready=1", [])?;
        t.commit()?;
    }
    let n = count(&b, true)?;
    c.execute("UPDATE job SET target=?", [n])?;
    if mode == "retry" {
        c.execute("UPDATE files SET status=0,error=NULL WHERE status=3", [])?;
    }
    let counts = restore(&c)?;
    {
        let mut s = state();
        s.total = counts.total;
        s.copied = counts.copied;
        s.skipped = counts.skipped;
        s.errors = counts.errors;
        s.target = n;
        s.phase = if initial.moving {
            "이동 중"
        } else {
            "복사 중"
        }
        .into();
    }
    let started = Instant::now();
    let mut done = 0;
    loop {
        check()?;
        use rusqlite::OptionalExtension;
        let next = c
            .query_row(
                "SELECT id,path FROM files WHERE status=0 ORDER BY id LIMIT 1",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((id, key)) = next else { break };
        state().file = key.clone();
        ensure!(
            format!("{}-{}", identity(&a)?, identity(&b)?) == ids,
            "드라이브가 변경되었습니다"
        );
        let (status, out, digest, error) = match if initial.moving {
            move_one(&mut c, id, &source, &key, &b, initial.created, &ids)
        } else {
            plan_file(&source, &key, &b, initial.created).and_then(copy_planned)
        } {
            Ok((k, p, h)) => (k, p, h, String::new()),
            Err(e) => {
                check()?;
                if !a.is_dir()
                    || !b.is_dir()
                    || matches!(
                        e.downcast_ref::<std::io::Error>()
                            .and_then(|e| e.raw_os_error()),
                        Some(21 | 39 | 112 | 1167 | 1117 | 53 | 64)
                    )
                {
                    return Err(e);
                }
                (3, String::new(), String::new(), format!("{e:#}"))
            }
        };
        let t = c.transaction()?;
        t.execute(
            "UPDATE files SET status=?,error=?,out=? WHERE id=?",
            params![status, error, out, id],
        )?;
        if status != 3 {
            t.execute(
                "INSERT OR REPLACE INTO history VALUES(?,?,?,?,?,datetime('now'))",
                params![
                    initial.src,
                    key,
                    initial.dst,
                    out,
                    (!digest.is_empty()).then_some(&digest)
                ],
            )?;
        }
        if initial.moving && status != 3 {
            if digest.is_empty() {
                t.execute("DELETE FROM pending_renames WHERE id=?", [id])?;
                t.execute("UPDATE job SET target=?", [state().target])?;
            } else {
                t.execute("DELETE FROM pending_moves WHERE id=?", [id])?;
            }
        }
        if status == 1 && !initial.moving {
            t.execute("UPDATE job SET target=target+1", [])?;
        }
        t.commit()?;
        let mut s = state();
        match status {
            1 => {
                s.copied += 1;
                if !initial.moving {
                    s.target += 1
                }
            }
            2 => s.skipped += 1,
            _ => s.errors += 1,
        }
        done += 1;
        s.seconds = started.elapsed().as_secs_f64();
        s.rate = (if initial.moving {
            done as f64
        } else {
            s.bytes as f64
        }) / s.seconds.max(0.001);
        s.eta = s.seconds * (s.total - s.copied - s.skipped - s.errors) as f64 / done as f64;
    }
    Ok(())
}

#[test]
fn roundtrip() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let a = root.join("source");
    let b = root.join("backup");
    let dbfile = root.join("test.sqlite");
    fs::create_dir_all(a.join("nested"))?;
    fs::create_dir(&b)?;
    fs::write(a.join("사진.jpg"), "one")?;
    fs::write(a.join("nested/사진.jpg"), "two")?;
    fs::write(a.join("empty"), "")?;
    let init = View {
        kinds: 63,
        src: a.display().to_string(),
        dst: b.display().to_string(),
        ..Default::default()
    };
    *state() = init.clone();
    run(&dbfile, "start")?;
    assert_eq!(state().copied, 3);
    assert_eq!(restore(&db(&dbfile)?)?.target, 3);
    let dir = b.join(Local::now().format("%Y/%m").to_string());
    assert!(dir.join("사진 (1).jpg").is_file());
    assert_eq!(count(&b, false)?, 3);
    *state() = init.clone();
    run(&dbfile, "start")?;
    assert_eq!(state().skipped, 3);
    assert_eq!(restore(&db(&dbfile)?)?.target, 3);
    let c = db(&dbfile)?;
    assert!(roots(&init.src, &a.join("nested").display().to_string(), &dbfile).is_err());
    c.execute("UPDATE files SET status=0 WHERE path='empty'", [])?;
    fs::remove_file(a.join("empty"))?;
    *state() = restore(&c)?;
    assert_eq!(state().phase, "중지됨");
    run(&dbfile, "resume")?;
    assert_eq!(state().errors, 1);
    fs::write(a.join("empty"), "")?;
    run(&dbfile, "retry")?;
    assert_eq!(state().errors, 0);
    assert_eq!(state().skipped, 3);
    assert_eq!(restore(&db(&dbfile)?)?.target, 3);
    state().stopping = true;
    assert!(run(&dbfile, "start").is_err());
    *state() = restore(&c)?;
    run(&dbfile, "resume")?;
    assert_eq!(state().skipped, 3);
    assert_eq!(restore(&db(&dbfile)?)?.target, 3);
    Ok(())
}

#[test]
fn filtered_resume() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let root = tempfile::tempdir()?;
    let src = root.path().join("in");
    let dst = root.path().join("out");
    let path = root.path().join("db");
    fs::create_dir_all(src.join("nested"))?;
    fs::create_dir(&dst)?;
    for name in [
        "nested/사진.HEIC",
        "a.JPG",
        "v.Mp4",
        "문서.hwpx",
        "song.Flac",
        "archive.zip",
        "README",
        "abc.xyz",
    ] {
        fs::write(src.join(name), name)?;
    }
    let legacy = Connection::open(&path)?;
    legacy.execute_batch("CREATE TABLE job(src,dst,created,ready,target);INSERT INTO job VALUES('a','b',0,1,0);CREATE TABLE draft(slot INTEGER PRIMARY KEY,src,dst,created,total,target);")?;
    drop(legacy);
    assert_eq!(restore(&db(&path)?)?.kinds, 63);
    assert_eq!(inspect_counts(&src)?, [2, 1, 1, 1, 1, 2]);
    let init = View {
        src: src.display().to_string(),
        dst: dst.display().to_string(),
        kinds: 3,
        ..Default::default()
    };
    *state() = View {
        stopping: true,
        ..init.clone()
    };
    assert!(run(&path, "start").is_err());
    *state() = restore(&db(&path)?)?;
    assert_eq!(state().kinds, 3);
    run(&path, "resume")?;
    assert_eq!(state().copied, 3);
    assert_eq!(count(&dst, false)?, 3);
    for f in walk(&dst) {
        assert_ne!(super::filter::kind(&f?) & 3, 0);
    }
    *state() = View {
        kinds: 12,
        ..init.clone()
    };
    run(&path, "start")?;
    assert_eq!(state().total, 2);
    assert_eq!(state().copied, 2);
    *state() = View { kinds: 63, ..init };
    run(&path, "start")?;
    assert_eq!(state().skipped, 5);
    assert_eq!(count(&dst, false)?, 8);
    Ok(())
}

#[test]
fn move_roundtrip() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let p = tmp.path();
    let a = p.join("source");
    let b = p.join("dest");
    let path = p.join("db");
    fs::create_dir_all(a.join("nested"))?;
    fs::create_dir(&b)?;
    fs::write(a.join("keep.txt"), "keep")?;
    fs::write(a.join("a.jpg"), "one")?;
    fs::write(a.join("nested/a.jpg"), "two")?;
    fs::write(a.join("z.jpg"), "match")?;
    let job = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        kinds: 3,
        moving: true,
        ..Default::default()
    };
    *state() = job.clone();
    run(&path, "start")?;
    assert_eq!(state().copied, 3);
    assert_eq!(count(&a, false)?, 1);
    assert_eq!(count(&b, false)?, 3);
    assert_eq!(fs::read(a.join("keep.txt"))?, b"keep");
    fs::write(a.join("z.jpg"), "match")?;
    *state() = View {
        stopping: true,
        ..job.clone()
    };
    assert!(run(&path, "start").is_err());
    let mut c = db(&path)?;
    *state() = restore(&c)?;
    assert!(state().moving);
    run(&path, "resume")?;
    assert_eq!(state().skipped, 1);
    assert!(!a.join("z.jpg").exists());
    assert_eq!(count(&b, false)?, 3);
    // Simulate a crash between deletion and the final SQLite update.
    let aa = a.canonicalize()?;
    let bb = b.canonicalize()?;
    let ids = format!("{}-{}", identity(&aa)?, identity(&bb)?);
    fs::write(a.join("z.jpg"), "match")?;
    let source = LocalSource(aa.clone(), 3);
    let result = move_one(&mut c, 1, &source, "z.jpg", &bb, 0, &ids)?;
    c.execute("UPDATE files SET status=0", [])?;
    *state() = restore(&c)?;
    run(&path, "resume")?;
    assert_eq!(state().errors, 0);
    fs::write(a.join("z.jpg"), "new contents")?;
    assert!(finish_move(&aa, &bb, "z.jpg", &result.1, &result.2, &ids).is_err());
    assert_eq!(fs::read(a.join("z.jpg"))?, b"new contents");
    fs::write(&result.1, "changed")?;
    assert!(finish_move(&aa, &bb, "z.jpg", &result.1, &result.2, &ids).is_err());
    assert!(a.join("z.jpg").exists());
    let extra = a.join("stream.jpg");
    fs::write(&extra, "data")?;
    if fs::write(a.join("stream.jpg:extra"), "additional").is_ok() {
        assert!(check_streams(&File::open(&extra)?).is_err());
    }
    Ok(())
}

#[test]
fn native_move_and_recovery() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let a = tmp.path().join("in");
    let b = tmp.path().join("out");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let path = tmp.path().join("db");
    let src = a.join("영상.mp4");
    File::create(&src)?.set_len(512 * 1024 * 1024)?;
    let before = identity(&src)?;
    let job = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        kinds: 3,
        moving: true,
        ..Default::default()
    };
    *state() = job;
    let started = Instant::now();
    run(&path, "start")?;
    let elapsed = started.elapsed();
    assert_eq!(state().errors, 0);
    assert_eq!(state().bytes, 0);
    let dest = walk(&b).next().unwrap()?;
    assert_eq!(identity(&dest)?, before);
    assert!(!src.exists());
    assert_eq!(dest.metadata()?.len(), 512 * 1024 * 1024);
    println!(
        "512 MiB logical file: {:?}, identical volume + file index, zero copy bytes",
        elapsed
    );
    let c = db(&path)?;
    let out = dest.canonicalize()?.display().to_string();
    c.execute(
        "INSERT INTO pending_renames VALUES(1,?,?)",
        params![out, before],
    )?;
    c.execute("UPDATE files SET status=0", [])?;
    *state() = restore(&c)?;
    run(&path, "resume")?;
    assert_eq!(state().target, 1);
    assert_eq!(state().copied, 1);
    assert_eq!(state().errors, 0);
    fs::write(&src, b"other")?;
    assert!(rename_only(&src, &dest).is_err());
    assert_eq!(fs::read(&src)?, b"other");
    assert_eq!(identity(&dest)?, before);
    let token = identity(&src)?;
    c.execute(
        "INSERT INTO pending_renames VALUES(1,?,?)",
        params![out, token],
    )?;
    assert!(recover_rename(&c, 1, &src, &b.canonicalize()?)?.is_none());
    assert!(src.exists());
    Ok(())
}

#[test]
fn different_volume_move() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let other = tempfile::tempdir_in(std::env::current_dir()?.join("target"))?;
    let a = tmp.path().join("source");
    let b = other.path().join("destination");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    if identity(&a)?.split(':').next() == identity(&b)?.split(':').next() {
        println!("Skipped: no second volume");
        return Ok(());
    }
    let src = a.join("sample.jpg");
    let data = vec![42u8; 1048576];
    fs::write(&src, &data)?;
    assert_eq!(
        rename_only(&src, &b.join("probe"))
            .unwrap_err()
            .raw_os_error(),
        Some(17)
    );
    assert!(src.exists());
    *state() = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        kinds: 3,
        moving: true,
        ..Default::default()
    };
    run(&tmp.path().join("db"), "start")?;
    assert_eq!(state().errors, 0);
    assert_eq!(state().bytes, 1048576);
    assert_eq!(state().target, 1);
    assert!(!src.exists());
    assert_eq!(fs::read(walk(&b).next().unwrap()?)?, data);
    println!("Different volumes: Windows error 17, verified fallback, source removed");
    Ok(())
}
