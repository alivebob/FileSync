use super::*;
use rusqlite::OptionalExtension;
pub(super) fn schema(c: &Connection) -> Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS versions(file_id INTEGER,digest BLOB,out TEXT,size INTEGER,UNIQUE(file_id,digest));CREATE TABLE IF NOT EXISTS scan_errors(path TEXT,reason TEXT); CREATE TABLE IF NOT EXISTS interrupted(slot INTEGER PRIMARY KEY); CREATE TABLE IF NOT EXISTS cycle(slot INTEGER PRIMARY KEY, batch INTEGER,seen INTEGER,added INTEGER,changed INTEGER,carry INTEGER,updated TEXT, synced TEXT);
 CREATE TABLE IF NOT EXISTS issues(id INTEGER PRIMARY KEY,reason TEXT);CREATE TABLE IF NOT EXISTS checks(slot INTEGER PRIMARY KEY, result TEXT);")?;
    if !c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('files') WHERE name='batch')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        c.execute_batch("BEGIN IMMEDIATE;ALTER TABLE files ADD COLUMN batch INTEGER NOT NULL DEFAULT 0;ALTER TABLE files ADD COLUMN modified INTEGER;COMMIT;")?;
    }
    c.execute_batch("CREATE INDEX IF NOT EXISTS batch_status ON files(batch,status,id);")?;
    // Retire pre-filter pending and failed entries, retaining completed backup history.
    if c.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? < 2 {
        let tx = c.unchecked_transaction()?;
        let root: String = tx.query_row(
            "SELECT coalesce((SELECT src FROM job LIMIT 1),'')",
            [],
            |r| r.get(0),
        )?;
        let excluded = crate::filter::excluded_source(&root);
        let retired=tx.execute("UPDATE files SET status=5,batch=-1,error=NULL WHERE status IN (0,3) AND (size<=? OR ? OR instr('/'||lower(replace(path,char(92),'/')), '/.thumbnails/')>0)",params![crate::filter::EXCLUDED_MAX_BYTES,excluded])?;
        if retired > 0 {
            tx.execute(
                "UPDATE cycle SET seen=max(0,seen-?1),carry=max(0,carry-?1)",
                [retired],
            )?;
        }
        tx.execute("DELETE FROM scan_errors WHERE instr('/'||lower(replace(path,char(92),'/'))||'/', '/.thumbnails/')>0",[])?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    Ok(())
}
pub(super) fn summary(c: &Connection, s: &mut View) -> Result<()> {
    if let Some((seen, added, changed, carry, updated, synced)) = c
        .query_row(
            "SELECT seen,added,changed,carry,updated,synced FROM cycle",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?
    {
        s.seen = seen;
        s.added = added;
        s.changed = changed;
        s.carry = carry;
        s.updated = updated;
        s.synced = synced;
    } else {
        s.seen = s.total;
    }
    s.scan_errors = c.query_row("SELECT count(*) FROM scan_errors", [], |r| r.get(0))?;
    s.issues = c.query_row("SELECT count(*) FROM issues", [], |r| r.get(0))?;
    if s.phase == "중지됨"
        && !s.updated.is_empty()
        && s.total > 0
        && s.copied + s.skipped + s.errors + s.missing == 0
    {
        s.phase = "진행 대기".into();
    }
    s.verification = c
        .query_row("SELECT result FROM checks", [], |r| r.get(0))
        .optional()?
        .unwrap_or_default();
    Ok(())
}
pub(super) fn now() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

// The Windows directory iterator already carries size, attributes and timestamps.
pub(super) fn visit(
    root: &Path,
    controlled: bool,
    source: bool,
    f: &mut dyn FnMut(&Path, &fs::Metadata) -> Result<()>,
) -> Result<()> {
    for entry in fs::read_dir(root).with_context(|| root.display().to_string())? {
        if controlled {
            check()?
        }
        let e = entry?;
        let m = e.metadata()?;
        if m.file_attributes() & 0x400 != 0 {
            continue;
        }
        let p = e.path();
        if m.is_dir() {
            if source
                && e.file_name()
                    .to_str()
                    .is_some_and(crate::filter::excluded_dir)
            {
                continue;
            }
            visit(&p, controlled, source, f)?
        } else if m.is_file() && (!source || !crate::filter::excluded_size(m.len())) {
            f(&p, &m)?
        }
    }
    Ok(())
}
pub(super) fn refresh(
    c: &mut Connection,
    source: &dyn Source,
    initial: &View,
    first: bool,
) -> Result<()> {
    let tx = c.transaction()?;
    let batch: i64 = tx.query_row("SELECT coalesce(max(batch),0)+1 FROM cycle", [], |r| {
        r.get(0)
    })?;
    let mut present = std::collections::HashSet::new();
    let (mut seen, mut added, mut changed) = (0u64, 0u64, 0u64);
    {
        let mut s = state();
        s.total = 0;
        s.seen = 0;
        s.copied = 0;
        s.skipped = 0;
        s.errors = 0;
        s.missing = 0;
        s.scan_errors = 0;
        s.updated.clear();
        s.phase = "소스 탐색 중".into();
    }
    {
        let has_issues = tx.query_row("SELECT EXISTS(SELECT 1 FROM issues)", [], |r| {
            r.get::<_, bool>(0)
        })?;
        let mut defects = tx.prepare("SELECT EXISTS(SELECT 1 FROM issues WHERE id=?)")?;
        let mut legacy = tx.prepare("SELECT out FROM files WHERE id=?")?;
        let mut baseline = tx.prepare("UPDATE files SET modified=? WHERE id=?")?;
        let mut find = tx.prepare("SELECT size,modified,status,id FROM files WHERE path=?")?;
        let mut insert =
            tx.prepare("INSERT INTO files(path,size,modified,batch) VALUES(?,?,?,?)")?;
        let mut queue = tx
            .prepare("UPDATE files SET batch=?,size=?,modified=?,status=0,error=NULL WHERE id=?")?;
        source.scan(&mut |key, size, stamp| {
            seen += 1;
            let old = if first {
                None
            } else {
                find.query_row([&key], |r| {
                    Ok((
                        r.get::<_, u64>(0)?,
                        r.get::<_, Option<u64>>(1)?,
                        r.get::<_, i32>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .optional()?
            };
            match old {
                None => {
                    insert.execute(params![key, size, stamp, batch])?;
                    added += 1;
                }
                Some((n, mut m, status, id)) => {
                    if !initial.moving && matches!(status, 1 | 2) {
                        present.insert(id);
                    }
                    if m.is_none() && !initial.moving && matches!(status, 1 | 2) && n == size {
                        let out: Option<String> = legacy.query_row([id], |r| r.get(0))?;
                        if let Some(meta) = out.and_then(|p| {
                            fs::symlink_metadata(Path::new(&initial.dst).join(p)).ok()
                        }) {
                            if meta.is_file()
                                && meta.file_attributes() & 0x400 == 0
                                && meta.file_size() == size
                                && meta.last_write_time() == stamp
                            {
                                baseline.execute(params![stamp, id])?;
                                m = Some(stamp);
                            }
                        }
                    }
                    let incomplete = status == 0 || status == 3;
                    if incomplete
                        || status == 4
                        || initial.moving
                        || m == Some(0)
                        || (stamp == 0 && mtp::is(&initial.src))
                        || n != size
                        || m != Some(stamp)
                        || (has_issues && defects.query_row([id], |r| r.get::<_, bool>(0))?)
                    {
                        queue.execute(params![batch, size, stamp, id])?;
                        if !incomplete {
                            if initial.moving {
                                added += 1
                            } else {
                                changed += 1
                            }
                        }
                    }
                }
            }
            if seen % 128 == 0 {
                let mut s = state();
                s.seen = seen;
                s.total = added + changed;
            }
            Ok(())
        })?;
    }
    let problems = source.scan_problems();
    // An absent original can return with a reused name, byte length and timestamp.
    // Keep its successful output, but require a content comparison when it returns.
    if !first && !initial.moving && problems.is_empty() {
        let mut query =
            tx.prepare("SELECT id FROM files WHERE status IN(1,2) AND modified IS NOT 0")?;
        let mut absent = vec![];
        for id in query.query_map([], |r| r.get::<_, i64>(0))? {
            let id = id?;
            if !present.contains(&id) {
                absent.push(id);
            }
        }
        let mut mark = tx.prepare("UPDATE files SET modified=0 WHERE id=?")?;
        for id in absent {
            mark.execute([id])?;
        }
    }
    tx.execute("DELETE FROM scan_errors", [])?;
    for (path, reason) in &problems {
        tx.execute("INSERT INTO scan_errors VALUES(?,?)", params![path, reason])?;
    }
    // Keep unfinished records even if a device was unplugged after a native rename.
    tx.execute(
        "UPDATE files SET batch=?,status=0,error=NULL WHERE status IN(0,3) AND batch<>?",
        params![batch, batch],
    )?;
    let total: u64 = tx.query_row("SELECT count(*) FROM files WHERE batch=?", [batch], |r| {
        r.get(0)
    })?;
    let carry = total - added - changed;
    let updated = if first { String::new() } else { now() };
    let synced = if total == 0 && problems.is_empty() {
        now()
    } else {
        initial.synced.clone()
    };
    tx.execute(
        "INSERT OR REPLACE INTO cycle VALUES(1,?,?,?,?,?,?,?)",
        params![batch, seen, added, changed, carry, updated, synced],
    )?;
    tx.execute("UPDATE job SET ready=1", [])?;
    tx.execute(
        "DELETE FROM issues WHERE id IN (SELECT id FROM files WHERE batch=?)",
        [batch],
    )?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM issues)", [], |r| {
        r.get::<_, bool>(0)
    })? {
        tx.execute("DELETE FROM checks", [])?;
    }
    check()?;
    tx.commit()?;
    let mut s = state();
    s.total = total;
    s.scan_errors = problems.len() as u64;
    s.seen = seen;
    s.added = added;
    s.changed = changed;
    s.carry = carry;
    s.updated = updated;
    s.synced = synced;
    Ok(())
}

pub(super) fn verify(
    c: &mut Connection,
    a: &Path,
    b: &Path,
    deep: bool,
    route: Option<&mtp::Route>,
) -> Result<()> {
    let tx = c.transaction()?;
    tx.execute("DELETE FROM issues", [])?;
    let mut upgraded = Vec::new();
    let (mut checked, mut bad, mut unavailable) = (0u64, 0u64, 0u64);
    {
        let mut q = tx.prepare("SELECT CASE WHEN f.status IN(1,2) AND f.out=v.out THEN f.id ELSE -v.rowid END, f.path,v.size,v.out,v.digest FROM versions v JOIN files f ON v.file_id=f.id
 UNION ALL SELECT id,path,size,out,NULL FROM files WHERE status IN(1,2) AND NOT EXISTS(SELECT 1 FROM versions v WHERE v.file_id=files.id AND v.out=files.out)")?;
        let mut rows = q.query([])?;
        let mut report = tx.prepare("INSERT OR REPLACE INTO issues VALUES(?,?)")?;
        while let Some(r) = rows.next()? {
            check()?;
            let id: i64 = r.get(0)?;
            let key: String = r.get(1)?;
            let size: u64 = r.get(2)?;
            let label: String = r.get(3)?;
            let digest: Option<Vec<u8>> = r.get(4)?;
            let path = b.join(&label);
            let result = (|| -> Result<()> {
                if let Some(r) = route.filter(|r| !r.inbound()) {
                    if !r.verify(&key, &label, size, deep)? {
                        unavailable += 1;
                    }
                    return Ok(());
                }
                ensure!(
                    path.is_file() && !reparse(&path)? && path.canonicalize()?.starts_with(b),
                    "타겟 파일 없음 또는 경로 변경"
                );
                ensure!(path.metadata()?.len() == size, "타겟 크기 불일치");
                if deep {
                    if let Some(expected) = digest {
                        ensure!(
                            hash(File::open(&path)?)?.as_bytes().as_slice() == expected,
                            "백업 시점과 내용 불일치"
                        );
                        return Ok(());
                    }
                    let original = if let Some(r) = route {
                        r.source_hash(&key)?
                    } else if a.as_os_str().is_empty() {
                        None
                    } else {
                        let src = a.join(&key);
                        if !src.try_exists()? {
                            None
                        } else {
                            ensure!(
                                !reparse(&src)? && src.canonicalize()?.starts_with(a),
                                "소스 경로 변경"
                            );
                            Some(hash(File::open(src)?)?)
                        }
                    };
                    if let Some(original) = original {
                        ensure!(original == hash(File::open(&path)?)?, "내용 불일치");
                        upgraded.push((id, original, label.clone(), size));
                    } else {
                        unavailable += 1;
                    }
                }
                Ok(())
            })();
            if let Err(e) = result {
                check()?;
                if e.is::<mtp::recovery::Offline>() {
                    return Err(e).with_context(|| format!("[백업 검증] {key}"));
                }
                bad += 1;
                report.execute(params![id, format!("[백업 검증] {} · {e:#}", label)])?;
            }
            checked += 1;
            if checked % 32 == 0 {
                state().file = format!("검사한 파일 {checked}개")
            }
        }
    }
    for (id, h, out, size) in upgraded {
        tx.execute(
            "INSERT OR IGNORE INTO versions(file_id,digest,out,size) VALUES(?,?,?,?)",
            params![id, h.as_bytes().as_slice(), out, size],
        )?;
    }
    let n = if let Some(r) = route {
        r.count()?
    } else {
        count(b, true)?
    };
    tx.execute("UPDATE job SET target=?", [n])?;
    let message = format!(
        "{} 검증 {}건 · 이상 {}건{}",
        if deep { "내용" } else { "경로·크기" },
        checked,
        bad,
        if unavailable > 0 {
            format!(" · 비교 기준 없는 {unavailable}건은 크기만 검사")
        } else {
            String::new()
        }
    );
    tx.execute("INSERT OR REPLACE INTO checks VALUES(1,?)", [message])?;
    check()?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn perform(path: &Path, mode: &str) -> Result<View> {
        state().bytes = 0;
        run(path, mode)?;
        let v = restore(&db(path)?)?;
        *state() = v.clone();
        Ok(v)
    }
    #[test]
    fn merge_repair_and_reconnect() -> Result<()> {
        let _lock = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        let root = tempfile::tempdir()?;
        let a = root.path().join("src");
        let b = root.path().join("dst");
        let path = root.path().join("db");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        for key in ["a.jpg", "b.jpg", "c.jpg", "d.jpg", "e.jpg", "skip.txt"] {
            fs::write(a.join(key), key)?;
        }
        *state() = View {
            src: a.display().to_string(),
            dst: b.display().to_string(),
            kinds: 3,
            ..Default::default()
        };
        let v = perform(&path, "start")?;
        assert_eq!(v.copied, 5);
        let c = db(&path)?;
        let dest = |key: &str| -> Result<PathBuf> {
            Ok(b.join(
                c.query_row("SELECT out FROM files WHERE path=?", [key], |r| {
                    r.get::<_, String>(0)
                })?,
            ))
        };
        c.execute("UPDATE files SET modified=NULL", [])?;
        let unchanged = perform(&path, "update")?;
        assert_eq!(unchanged.total, 0);
        assert!(!unchanged.synced.is_empty());
        let orig = dest("a.jpg")?;
        fs::write(a.join("a.jpg"), "new")?;
        fs::write(a.join("f.mp4"), "new")?;
        fs::remove_file(a.join("e.jpg"))?;
        c.execute("UPDATE files SET status=3 WHERE path='b.jpg'", [])?;
        c.execute("UPDATE files SET status=0 WHERE path='c.jpg'", [])?;
        let v = perform(&path, "update")?;
        assert_eq!(
            (v.total, v.added, v.changed, v.carry, v.seen),
            (4, 1, 1, 2, 5)
        );
        assert_eq!(v.phase, "진행 대기");
        assert_eq!(count(&b, false)?, 5);
        state().stopping = true;
        assert!(run(&path, "update").is_err());
        *state() = restore(&c)?;
        assert_eq!(state().total, 4);
        let v = perform(&path, "resume")?;
        assert_eq!((v.copied, v.skipped, v.errors), (2, 2, 0));
        assert_eq!(fs::read(orig)?, b"a.jpg");
        assert!(dest("e.jpg")?.exists());
        fs::remove_file(dest("d.jpg")?)?;
        assert_eq!(perform(&path, "update")?.total, 0);
        assert_eq!(perform(&path, "verify")?.issues, 1);
        assert_eq!(perform(&path, "update")?.total, 1);
        assert_eq!(perform(&path, "resume")?.copied, 1);
        fs::write(dest("a.jpg")?, "bad")?;
        assert_eq!(perform(&path, "verify")?.issues, 0);
        assert_eq!(perform(&path, "deep")?.issues, 1);
        assert_eq!(perform(&path, "update")?.total, 1);
        assert_eq!(perform(&path, "resume")?.copied, 1);
        assert_eq!(perform(&path, "deep")?.issues, 0);
        Ok(())
    }
    #[test]
    fn reused_path_after_move() -> Result<()> {
        let _lock = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        let root = tempfile::tempdir()?;
        let a = root.path().join("src");
        let b = root.path().join("dst");
        let path = root.path().join("db");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        let file = a.join("one.jpg");
        fs::write(&file, "aaa")?;
        let time = file.metadata()?.modified()?;
        *state() = View {
            src: a.display().to_string(),
            dst: b.display().to_string(),
            moving: true,
            kinds: 3,
            ..Default::default()
        };
        perform(&path, "start")?;
        assert_eq!(perform(&path, "update")?.total, 0);
        fs::write(&file, "bbb")?;
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(time)?;
        assert_eq!(perform(&path, "update")?.added, 1);
        assert!(file.exists());
        assert_eq!(perform(&path, "resume")?.copied, 1);
        assert!(!file.exists());
        assert_eq!(count(&b, false)?, 2);
        Ok(())
    }
}
