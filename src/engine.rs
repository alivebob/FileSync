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
#[cfg(test)]
use walkdir::WalkDir;
mod incremental;
pub mod mtp;
mod wpd;
use incremental as inc;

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
    pub seen: u64,
    pub added: u64,
    pub changed: u64,
    pub carry: u64,
    pub synced: String,
    pub updated: String,
    pub verification: String,
    pub issues: u64,
    pub target: u64,
    pub copied: u64,
    pub skipped: u64,
    pub missing: u64,
    pub scan_errors: u64,
    pub errors: u64,
    pub file: String,
    pub bytes: u64,
    pub seconds: f64,
    pub rate: f64,
    pub download_rate: f64,
    #[serde(skip)]
    pub(crate) download_bytes: u64,
    #[serde(skip)]
    pub(crate) download_time: f64,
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
    inc::schema(&c)?;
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
            .prepare("SELECT status,count(*) FROM files WHERE batch=coalesce((SELECT batch FROM cycle),0) GROUP BY status")?
            .query_map([], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, u64>(1)?)))?
        {
            let (k, n) = pair?;
            s.total += n;
            match k {
                1 => s.copied = n,
                2 => s.skipped = n,
                3 => s.errors = n,4=>s.missing=n,
                _ => {}
            }
        }
        s.phase = if ready && s.total == s.copied + s.skipped + s.errors + s.missing {
            "완료"
        } else {
            "중지됨"
        }
        .into();
    }
    inc::summary(c, &mut s)?;
    if !s.phase.is_empty()
        && c.query_row("SELECT EXISTS(SELECT 1 FROM interrupted)", [], |r| {
            r.get::<_, bool>(0)
        })?
    {
        s.phase = "중지됨".into();
    }
    Ok(s)
}
fn reparse(p: &Path) -> Result<bool> {
    Ok(fs::symlink_metadata(p)?.file_attributes() & 0x400 != 0)
}
#[cfg(test)]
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
    inc::visit(root, controlled, false, &mut |_, _| {
        n += 1;
        Ok(())
    })?;
    Ok(n)
}
pub fn inspect_counts(root: &Path) -> Result<[u64; 6]> {
    ensure!(root.is_dir() && !reparse(root)?, "일반 폴더를 선택하세요");
    let mut bins = [0; 6];
    inc::visit(root, false, true, &mut |p, _| {
        bins[super::filter::kind(p).trailing_zeros() as usize] += 1;
        Ok(())
    })?;
    Ok(bins)
}
trait Source {
    fn scan_problems(&self) -> Vec<(String, String)> {
        vec![]
    }
    fn captured(&self, key: &str) -> Option<chrono::NaiveDate>;
    fn scan(&self, visit: &mut dyn FnMut(String, u64, u64) -> Result<()>) -> Result<()>;
    fn open(&self, key: &str) -> Result<Media>;
}
struct Media {
    reader: Box<dyn Read + Send>,
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}
struct LocalSource(PathBuf, u8);
impl Source for LocalSource {
    fn captured(&self, key: &str) -> Option<chrono::NaiveDate> {
        super::capture::captured(&self.0.join(key))
    }
    fn scan(&self, visit: &mut dyn FnMut(String, u64, u64) -> Result<()>) -> Result<()> {
        inc::visit(&self.0, true, true, &mut |p, m| {
            if super::filter::kind(p) & self.1 != 0 {
                visit(
                    p.strip_prefix(&self.0)?
                        .to_str()
                        .context("지원하지 않는 파일명")?
                        .into(),
                    m.file_size(),
                    m.last_write_time(),
                )?;
            }
            Ok(())
        })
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
    let mut buf = [0u8; 65536];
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

fn media_date(
    source: &dyn Source,
    key: &str,
    media: &Media,
    created: u8,
) -> Result<chrono::NaiveDate> {
    let fallback: DateTime<Local> = if created == 1 {
        media.created.context("생성일 없음")?
    } else {
        media.modified
    }
    .into();
    Ok(if created == 2 {
        source.captured(key)
    } else {
        None
    }
    .unwrap_or_else(|| fallback.date_naive()))
}
#[derive(Debug)]
struct BelowLimit;
impl std::fmt::Display for BelowLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("10KB 이하 파일 제외")
    }
}
impl std::error::Error for BelowLimit {}
fn plan_file(
    source: &dyn Source,
    key: &str,
    dst: &Path,
    created: u8,
) -> Result<(Media, PathBuf, Option<String>)> {
    let media = source.open(key)?;
    if crate::filter::excluded_size(media.size) {
        return Err(BelowLimit.into());
    }
    let date = media_date(source, key, &media, created)?;
    let (out, duplicate) = destination(key, dst, date, media.size, || {
        hash(source.open(key)?.reader)
    })?;
    Ok((media, out, duplicate))
}
fn destination(
    key: &str,
    dst: &Path,
    date: chrono::NaiveDate,
    size: u64,
    mut original: impl FnMut() -> Result<blake3::Hash>,
) -> Result<(PathBuf, Option<String>)> {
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
            if reparse(&out)? || !out.is_file() || out.metadata()?.len() != size {
                continue;
            }
            if expected.is_none() {
                expected = Some(original()?)
            }
            let digest = hash(File::open(&out)?)?;
            if Some(digest) == expected {
                return Ok((out, Some(digest.to_string())));
            }
            continue;
        }
        return Ok((out, None));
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
    let mut buf = vec![0; media.size.clamp(1, 1024 * 1024) as usize];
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
    // Flush before publishing. Never remove a source on a buffered-only copy.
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
        // Never remove a file replaced after the user reviewed the queue.
        let (size, stamp): (u64, Option<u64>) =
            c.query_row("SELECT size,modified FROM files WHERE id=?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if let Some(stamp) = stamp {
            let m = fs::symlink_metadata(&src)?;
            ensure!(
                m.last_write_time() == stamp && m.len() == size,
                "파일이 변경됐습니다. 소스 업데이트 후 진행하세요"
            );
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
type TransferResult = Result<(i32, String, String)>;
struct PendingFile {
    modified: Option<u64>,
    id: i64,
    key: String,
    size: u64,
}

// Journal a bounded set of non-conflicting moves before touching any source.
// After a crash recover_rename checks every recorded file ID independently.
fn direct_group(
    c: &mut Connection,
    group: &[PendingFile],
    source: &LocalSource,
    b: &Path,
    date: u8,
    ids: &str,
) -> Result<Vec<(i64, TransferResult)>> {
    let mut plans = Vec::with_capacity(group.len());
    let mut reserved = std::collections::HashSet::new();
    let mut active=c.prepare_cached("SELECT EXISTS(SELECT 1 FROM pending_renames WHERE id=?1 UNION ALL SELECT 1 FROM pending_moves WHERE id=?1)")?;
    for item in group {
        check()?;
        if active.query_row([item.id], |r| r.get::<_, bool>(0))? {
            break;
        }
        let Ok((media, out, None)) = plan_file(source, &item.key, b, date) else {
            break;
        };
        let src = source.0.join(&item.key);
        if !reserved.insert(out.to_string_lossy().to_lowercase()) {
            break;
        }
        let Ok(token) = identity(&src) else { break };
        if item.modified.is_some_and(|stamp| {
            media.size != item.size
                || src.metadata().ok().map(|m| m.last_write_time()) != Some(stamp)
        }) {
            break;
        }
        drop(media);
        plans.push((item.id, src, out, token));
    }
    drop(active);
    if plans.len() < 2 {
        return Ok(vec![]);
    }
    let tx = c.transaction()?;
    {
        let mut insert = tx.prepare("INSERT INTO pending_renames VALUES(?,?,?)")?;
        for (id, _, out, token) in &plans {
            insert.execute(params![id, out.to_str().context("타겟 경로 오류")?, token])?;
        }
    }
    tx.commit()?;
    let mut results = Vec::with_capacity(plans.len());
    for (id, src, out, token) in plans {
        if check().is_err() {
            break;
        }
        let result = (|| -> Result<_> {
            ensure!(
                format!("{}-{}", identity(&source.0)?, identity(b)?) == ids,
                "드라이브가 변경되었습니다"
            );
            ensure!(
                !reparse(&src)?
                    && src.canonicalize()?.starts_with(&source.0)
                    && identity(&src)? == token,
                "원본 경로 또는 파일 변경"
            );
            ensure!(
                out.parent()
                    .context("대상 폴더 없음")?
                    .canonicalize()?
                    .starts_with(b),
                "타겟 경로 변경"
            );
            rename_only(&src, &out)?;
            state().target += 1;
            Ok((1, out.to_string_lossy().into_owned(), String::new()))
        })();
        if result.is_err() {
            // Complete successful moves first. The regular path rechecks this
            // intent and handles races, locks and genuine cross-volume moves.
            break;
        }
        results.push((id, result))
    }
    Ok(results)
}

#[cfg(test)]
fn pending(c: &Connection, moving: bool) -> Result<Vec<PendingFile>> {
    batch(c, moving, false)
}
fn batch(c: &Connection, moving: bool, phone: bool) -> Result<Vec<PendingFile>> {
    let mut q = c.prepare_cached(
        "SELECT id,path,size,modified FROM files WHERE status=0 ORDER BY id LIMIT ?",
    )?;
    let mut rows = q.query([if moving { 32 } else { 4 }])?;
    let mut group = Vec::new();
    while let Some(r) = rows.next()? {
        let file = PendingFile {
            id: r.get(0)?,
            key: r.get(1)?,
            size: r.get(2)?,
            modified: r.get(3)?,
        };
        let large = !moving && file.size > (if phone { 160 } else { 2 }) * 1024 * 1024;
        if large && !group.is_empty() {
            break;
        }
        group.push(file);
        if large {
            break;
        }
    }
    Ok(group)
}
// Resolve names in queue order. A second occurrence of a destination waits
// for the first publish before we compare contents or assign a suffix.
fn copy_group(
    group: Vec<PendingFile>,
    source: &LocalSource,
    b: &Path,
    date: u8,
) -> Vec<(i64, TransferResult)> {
    let mut plans = vec![];
    let mut reserved = std::collections::HashSet::new();
    for file in group {
        let plan = plan_file(source, &file.key, b, date);
        if let Ok((_, out, None)) = &plan {
            if !reserved.insert(out.to_string_lossy().to_lowercase()) {
                break;
            }
        }
        plans.push((file.id, plan));
    }
    if plans.len() == 1 {
        let (id, plan) = plans.pop().unwrap();
        return vec![(id, plan.and_then(copy_planned))];
    }
    std::thread::scope(|scope| {
        let jobs: Vec<_> = plans
            .into_iter()
            .map(|(id, plan)| (id, scope.spawn(move || plan.and_then(copy_planned))))
            .collect();
        jobs.into_iter()
            .map(|(id, j)| {
                (
                    id,
                    j.join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("복사 작업 실패"))),
                )
            })
            .collect()
    })
}

pub fn run(path: &Path, mode: &str) -> Result<()> {
    let mut c = db(path)?;
    let initial = state().clone();
    if !matches!(mode, "verify" | "deep") {
        ensure!(
            !crate::filter::excluded_source(&initial.src),
            ".thumbnails 폴더는 백업에서 제외됩니다. 다른 소스를 선택하세요."
        );
    }
    // A local archive remains verifiable after its source phone is disconnected.
    if matches!(mode, "verify" | "deep") && mtp::is(&initial.src) && !mtp::is(&initial.dst) {
        let b = Path::new(&initial.dst);
        ensure!(
            b.is_dir() && !reparse(b)?,
            "[백업 검증] 타겟 연결 확인 · {}",
            initial.dst
        );
        let b = b.canonicalize()?;
        let saved: String = c.query_row("SELECT ids FROM roots", [], |r| r.get(0))?;
        ensure!(
            saved
                .rsplit_once('|')
                .is_some_and(|(_, id)| identity(&b).ok().as_deref() == Some(id)),
            "[백업 검증] 타겟이 변경되었습니다 · {}",
            initial.dst
        );
        let legacy=mode=="deep"&&c.query_row("SELECT EXISTS(SELECT 1 FROM files f WHERE f.status IN(1,2) AND NOT EXISTS(SELECT 1 FROM versions v WHERE v.file_id=f.id AND v.out=f.out))",[],|r|r.get::<_,bool>(0))?;
        let source = if legacy {
            mtp::Route::open(&initial, path, mode)
                .ok()
                .filter(|r| r.ids == saved)
        } else {
            None
        };
        check()?;
        return inc::verify(&mut c, Path::new(""), &b, mode == "deep", source.as_ref());
    }
    let route = if mtp::is(&initial.src) || mtp::is(&initial.dst) {
        Some(mtp::Route::open(&initial, path, mode)?)
    } else {
        None
    };
    run_connected(path, mode, c, initial, route)
}
fn run_connected(
    path: &Path,
    mode: &str,
    mut c: Connection,
    initial: View,
    route: Option<mtp::Route>,
) -> Result<()> {
    let (a, b, ids) = if let Some(r) = &route {
        (r.a.clone(), r.b.clone(), r.ids.clone())
    } else {
        let (a, b) = roots(&initial.src, &initial.dst, path)?;
        let ids = format!("{}-{}", identity(&a)?, identity(&b)?);
        (a, b, ids)
    };
    let source = LocalSource(a.clone(), initial.kinds);
    ensure!(
        (1..=super::filter::ALL).contains(&initial.kinds),
        "파일 종류를 선택하세요"
    );
    if mode == "start" {
        let t = c.transaction()?;
        t.execute_batch("DELETE FROM interrupted;DELETE FROM versions;DELETE FROM scan_errors;DELETE FROM cycle;DELETE FROM checks;DELETE FROM issues;DELETE FROM pending_renames;DELETE FROM pending_moves;DELETE FROM draft;DELETE FROM files;DELETE FROM job;CREATE TABLE IF NOT EXISTS roots(ids);DELETE FROM roots;")?;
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
    if matches!(mode, "verify" | "deep") {
        return inc::verify(&mut c, &a, &b, mode == "deep", route.as_ref());
    }
    // Slot 2 resumes a cancelled incremental scan. Slot 1 covers transfer and target counting.
    if mode == "sync" {
        c.execute("INSERT OR IGNORE INTO interrupted VALUES(2)", [])?;
    }
    let rescan = c.query_row(
        "SELECT EXISTS(SELECT 1 FROM interrupted WHERE slot=2)",
        [],
        |r| r.get::<_, bool>(0),
    )?;
    if !ready || mode == "update" || rescan {
        let remote_source = route.as_ref().map(|r| r.source(&initial));
        inc::refresh(
            &mut c,
            remote_source.as_deref().unwrap_or(&source),
            &initial,
            !ready && mode != "update",
        )?;
    }
    if mode == "update" {
        return Ok(());
    }
    let n = initial.target;
    if initial.moving {
        c.execute_batch("PRAGMA synchronous=FULL;")?;
    }

    c.execute("INSERT OR IGNORE INTO interrupted VALUES(1)", [])?;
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
        s.missing = counts.missing;
        s.scan_errors = counts.scan_errors;
        s.target = n;
        s.download_rate = 0.;
        s.download_bytes = 0;
        s.download_time = 0.;
        s.phase = if initial.moving {
            "이동 중"
        } else {
            "복사 중"
        }
        .into();
    }
    let started = Instant::now();
    let mut done = 0;
    let same_volume =
        initial.moving && identity(&a)?.split(':').next() == identity(&b)?.split(':').next();
    let mut flush = Instant::now();
    let outcome = (|| -> Result<()> {
        loop {
            if !initial.moving
                && !c.is_autocommit()
                && (done % 128 == 0
                    || flush.elapsed() >= Duration::from_millis(500)
                    || state().paused)
            {
                c.execute_batch("COMMIT")?;
                flush = Instant::now();
            }
            check()?;
            let group = batch(
                &c,
                initial.moving,
                route.as_ref().is_some_and(|r| r.inbound()),
            )?;
            let Some(first) = group.first() else { break };
            state().file = first.key.clone();
            ensure!(
                if let Some(r) = &route {
                    r.connected()
                } else {
                    format!("{}-{}", identity(&a)?, identity(&b)?) == ids
                },
                "드라이브가 변경되었습니다"
            );
            let results = if let Some(r) = &route {
                r.transfers(&initial, &group)
            } else if initial.moving {
                let fast = if same_volume && group.len() > 1 {
                    direct_group(&mut c, &group, &source, &b, initial.created, &ids)?
                } else {
                    vec![]
                };
                if !fast.is_empty() {
                    fast
                } else {
                    check()?;
                    let id = first.id;
                    let result =
                        move_one(&mut c, id, &source, &first.key, &b, initial.created, &ids);
                    vec![(id, result)]
                }
            } else {
                copy_group(group, &source, &b, initial.created)
            };
            for (id, result) in results {
                let (status, out, digest, error) = match result {
                    Ok((k, p, h)) => (k, p, h, String::new()),
                    Err(e) if e.is::<BelowLimit>() => {
                        c.execute(
                            "UPDATE files SET status=5,batch=-1,error=NULL WHERE id=?",
                            [id],
                        )?;
                        let mut s = state();
                        s.total = s.total.saturating_sub(1);
                        continue;
                    }
                    Err(e) if e.is::<mtp::recovery::Gone>() => {
                        (4, String::new(), String::new(), format!("{e:#}"))
                    }
                    Err(e) => {
                        check()?;
                        let key: String =
                            c.query_row("SELECT path FROM files WHERE id=?", [id], |r| r.get(0))?;
                        let operation = if initial.moving {
                            "파일 이동"
                        } else {
                            "파일 복사"
                        };
                        let e = e.context(format!(
                            "[{operation}] {}\\{}",
                            mtp::recovery::display(&initial.src),
                            key
                        ));
                        if (route.is_none() && (!a.is_dir() || !b.is_dir()))
                            || (route.as_ref().is_some_and(|r| {
                                e.is::<mtp::recovery::Offline>() || !r.connected()
                            }))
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
                if c.is_autocommit() {
                    c.execute_batch("BEGIN IMMEDIATE")?;
                }
                let t = &c;
                let relative = Path::new(&out)
                    .strip_prefix(&b)
                    .unwrap_or(Path::new(&out))
                    .to_string_lossy();
                t.prepare_cached("UPDATE files SET status=?,error=?,out=? WHERE id=?")?
                    .execute(params![status, error, relative, id])?;
                if matches!(status, 1 | 2) && !digest.is_empty() && !mtp::is(&initial.dst) {
                    let hash = blake3::Hash::from_hex(&digest)?;
                    t.prepare_cached("INSERT INTO versions(file_id,digest,out,size) SELECT id,?,?,size FROM files WHERE id=? ON CONFLICT(file_id,digest) DO UPDATE SET out=excluded.out,size=excluded.size")?.execute(params![hash.as_bytes().as_slice(),relative,id])?;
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

                let mut s = state();
                match status {
                    1 => {
                        s.copied += 1;
                        if !initial.moving {
                            s.target += 1
                        }
                    }
                    2 => s.skipped += 1,
                    4 => s.missing += 1,
                    _ => s.errors += 1,
                }
                done += 1;
                s.seconds = started.elapsed().as_secs_f64();
                s.rate = (if initial.moving {
                    done as f64
                } else {
                    s.bytes as f64
                }) / s.seconds.max(0.001);
                s.eta = s.seconds * (s.total - s.copied - s.skipped - s.errors - s.missing) as f64
                    / done as f64;
            }
            if initial.moving {
                c.execute_batch("COMMIT")?;
            }
        }
        Ok(())
    })();
    if !c.is_autocommit() {
        if initial.moving {
            c.execute_batch("ROLLBACK")?
        } else {
            c.execute_batch("COMMIT")?
        }
    }
    outcome?;
    {
        let mut s = state();
        s.phase = "타겟 업데이트 중".into();
        s.file.clear();
        s.rate = 0.;
        s.eta = 0.;
    }
    check()?;
    let target = if let Some(r) = &route {
        r.count()
    } else {
        count(&b, true)
    }
    .with_context(|| format!("[타겟 업데이트] {}", mtp::recovery::display(&initial.dst)))?;
    check()?;
    let tx = c.transaction()?;
    tx.execute("UPDATE job SET target=?", [target])?;
    tx.execute("DELETE FROM interrupted", [])?;
    state().target = target;
    if {
        let s = state();
        s.errors == 0 && s.scan_errors == 0 && s.missing == 0
    } {
        let stamp = inc::now();
        tx.execute("UPDATE cycle SET synced=?", [&stamp])?;
        state().synced = stamp;
    }
    tx.commit()?;
    Ok(())
}

#[test]
fn roundtrip() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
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
    let _fixtures = crate::filter::tiny_fixtures();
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
    let _fixtures = crate::filter::tiny_fixtures();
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
    c.execute(
        "UPDATE files SET modified=? WHERE id=1",
        [a.join("z.jpg").metadata()?.last_write_time()],
    )?;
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
    let _fixtures = crate::filter::tiny_fixtures();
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
    let _fixtures = crate::filter::tiny_fixtures();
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
#[cfg(test)]
mod bench;

#[test]
fn exclude_thumbnails_on_scan_update_and_resume() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let temp = tempfile::tempdir()?;
    let src = temp.path().join("src");
    let dst = temp.path().join("dst");
    let path = temp.path().join("job.sqlite");
    fs::create_dir(&dst)?;
    for dir in [
        ".thumbnails",
        "DCIM/.THUMBNAILS/nested",
        "DCIM/.thumbnails-old",
    ] {
        fs::create_dir_all(src.join(dir))?;
        fs::write(src.join(dir).join("image.jpg"), "sample")?;
    }
    assert_eq!(inspect_counts(&src)?[0], 1);
    assert_eq!(count(&src, false)?, 3);
    *state() = View {
        src: src.display().to_string(),
        dst: dst.display().to_string(),
        kinds: 63,
        moving: true,
        ..Default::default()
    };
    run(&path, "start")?;
    assert_eq!(count(&dst, false)?, 1);
    assert_eq!(count(&src, false)?, 2);
    {
        let c = db(&path)?;
        c.execute_batch(r"INSERT INTO files(path,status,batch) SELECT '.thumbnails\image.jpg',0,batch FROM cycle;
        INSERT INTO files(path,status,batch) SELECT 'DCIM\.THUMBNAILS\nested\image.jpg',3,batch FROM cycle;
        PRAGMA user_version=0;")?;
    }
    let saved = restore(&db(&path)?)?;
    assert_eq!((saved.total, saved.errors), (1, 0));
    *state() = saved;
    run(&path, "resume")?;
    run(&path, "update")?;
    assert_eq!(state().total, 0);
    assert_eq!(count(&src, false)?, 2);
    assert_eq!(count(&dst, false)?, 1);
    Ok(())
}

#[test]
fn size_boundary_and_legacy_queue() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    let path = tmp.path().join("db");
    fs::create_dir_all(src.join("sub"))?;
    fs::create_dir(&dst)?;
    for (key, n) in [
        ("empty", 0),
        ("small.mp4", 10239),
        ("sub/doc.pdf", 10240),
        ("photo.jpg", 10241),
    ] {
        File::create(src.join(key))?.set_len(n)?;
    }
    assert_eq!(inspect_counts(&src)?.iter().sum::<u64>(), 1);
    assert_eq!(count(&src, false)?, 4);
    *state() = View {
        src: src.display().to_string(),
        dst: dst.display().to_string(),
        kinds: 63,
        moving: true,
        ..Default::default()
    };
    run(&path, "start")?;
    assert_eq!(count(&src, false)?, 3);
    assert!(dst.exists() && !src.join("photo.jpg").exists());
    db(&path)?.execute_batch("INSERT INTO files(path,size,status,batch) SELECT 'empty',0,0,batch FROM cycle; INSERT INTO files(path,size,status,batch) SELECT 'small.mp4',10239,3,batch FROM cycle;PRAGMA user_version=1;")?;
    let saved = restore(&db(&path)?)?;
    assert_eq!((saved.total, saved.errors), (1, 0));
    *state() = saved;
    run(&path, "resume")?;
    run(&path, "update")?;
    assert_eq!(state().total, 0);
    assert_eq!(count(&src, false)?, 3);
    assert_eq!(count(&dst, false)?, 1);
    Ok(())
}

#[test]
fn sync_incremental_and_recount() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let tmp = tempfile::tempdir()?;
    let a = tmp.path().join("src");
    let b = tmp.path().join("dst");
    let path = tmp.path().join("job.db");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    *state() = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        kinds: 63,
        ..Default::default()
    };
    for (mode, n) in [("start", 1), ("sync", 2), ("sync", 3)] {
        if n < 3 {
            fs::write(a.join(format!("{n}.jpg")), vec![n as u8; 16384])?;
        }
        fs::write(b.join(format!("external{n}")), "test")?;
        run(&path, mode)?;
        let view = restore(&db(&path)?)?;
        assert_eq!(view.target, n + n.min(2));
        assert_eq!(view.copied, if n < 3 { 1 } else { 0 });
        assert_eq!(view.phase, "완료");
        *state() = view;
    }
    db(&path)?.execute("INSERT INTO interrupted VALUES(1)", [])?;
    assert_eq!(restore(&db(&path)?)?.phase, "중지됨");
    run(&path, "resume")?;
    assert_eq!(restore(&db(&path)?)?.target, 5);
    Ok(())
}
