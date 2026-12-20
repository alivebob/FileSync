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
    pub created: bool,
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
 CREATE INDEX IF NOT EXISTS pending ON files(status,id);
 CREATE TABLE IF NOT EXISTS history(src,path,dst,out,hash,stamp,PRIMARY KEY(src,path,dst));")?;
    Ok(c)
}
pub fn restore(c: &Connection) -> Result<View> {
    let mut s = View::default();
    if let Some((a, b, date, ready, n)) = c
        .prepare("SELECT * FROM job")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, bool>(3)?,
                r.get(4)?,
            ))
        })?
        .next()
        .transpose()?
    {
        s.src = a;
        s.dst = b;
        s.created = date;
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
trait Source {
    fn scan(&self, visit: &mut dyn FnMut(String, u64) -> Result<()>) -> Result<()>;
    fn open(&self, key: &str) -> Result<Media>;
}
struct Media {
    reader: Box<dyn Read>,
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
struct LocalSource(PathBuf);
impl Source for LocalSource {
    fn scan(&self, visit: &mut dyn FnMut(String, u64) -> Result<()>) -> Result<()> {
        for p in walk(&self.0) {
            check()?;
            let p = p?;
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

fn copy_one(
    source: &dyn Source,
    key: &str,
    dst: &Path,
    created: bool,
) -> Result<(i32, String, String)> {
    let mut media = source.open(key)?;
    let date: DateTime<Local> = if created {
        media.created.context("생성일 없음")?
    } else {
        media.modified
    }
    .into();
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
        let label = out.to_string_lossy().into_owned();
        if out.try_exists()? {
            if reparse(&out)? || !out.is_file() || out.metadata()?.len() != media.size {
                continue;
            }
            if expected.is_none() {
                expected = Some(hash(source.open(key)?.reader)?)
            }
            let digest = hash(File::open(&out)?)?;
            if Some(digest) == expected {
                return Ok((2, label, digest.to_string()));
            }
            continue;
        }
        let mut temp = NamedTempFile::new_in(&dir)?;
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
        return Ok((1, label, digest.to_string()));
    }
    unreachable!()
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
    let source = LocalSource(a.clone());
    if mode == "start" {
        let t = c.transaction()?;
        t.execute_batch("DELETE FROM draft;DELETE FROM files;DELETE FROM job;CREATE TABLE IF NOT EXISTS roots(ids);DELETE FROM roots;")?;
        t.execute("INSERT INTO roots VALUES(?)", [&ids])?;
        t.execute(
            "INSERT INTO job VALUES(?,?,?,0,0)",
            params![initial.src, initial.dst, initial.created],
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
        s.phase = "복사 중".into();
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
        let (status, out, digest, error) = match copy_one(&source, &key, &b, initial.created) {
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
                params![initial.src, key, initial.dst, out, digest],
            )?;
        }
        if status == 1 {
            t.execute("UPDATE job SET target=target+1", [])?;
        }
        t.commit()?;
        let mut s = state();
        match status {
            1 => {
                s.copied += 1;
                s.target += 1
            }
            2 => s.skipped += 1,
            _ => s.errors += 1,
        }
        done += 1;
        s.seconds = started.elapsed().as_secs_f64();
        s.rate = s.bytes as f64 / s.seconds.max(0.001);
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
