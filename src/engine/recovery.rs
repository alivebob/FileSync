use super::*;
use std::collections::HashSet;

#[derive(Debug)]
pub(crate) struct Offline;
impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "장치 연결 또는 저장소 접근이 중단됐습니다. 다시 연결한 뒤 이어서 진행하세요"
        )
    }
}
impl std::error::Error for Offline {}
#[derive(Debug)]
pub(crate) struct Gone(pub String);
impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "원본 없음 · {}", self.0)
    }
}
impl std::error::Error for Gone {}

#[derive(Default)]
pub(super) struct Recovery {
    pub path: String,
    pub root: RefCell<Option<String>>,
    pub missing: RefCell<HashSet<String>>,
    pub problems: RefCell<Vec<(String, String)>>,
}
pub(crate) fn display(p: &str) -> String {
    if is(p) {
        p.split('/').skip(3).collect::<Vec<_>>().join("\\")
    } else {
        p.into()
    }
}
fn wait(attempt: usize, control: bool) -> Result<()> {
    if !cfg!(test) {
        for _ in 0..(2 << attempt) {
            if control {
                check()?
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if control {
        check()?
    }
    Ok(())
}
pub(super) fn opening<T>(
    path: &str,
    control: bool,
    mut work: impl FnMut() -> Result<T>,
) -> Result<T> {
    for n in 0..=3 {
        match work() {
            Ok(value) => return Ok(value),
            Err(e) if n < 3 && e.is::<wpd::DeviceError>() => wait(n, control)?,
            Err(e) => {
                return Err(e).with_context(|| format!("[장치 연결 / 폴더 열기] {}", display(path)))
            }
        }
    }
    unreachable!()
}
impl Remote {
    pub(super) fn root_id(&self) -> String {
        self.recovery
            .root
            .borrow()
            .clone()
            .unwrap_or_else(|| self.root.clone())
    }
    fn reset_cache(&self) {
        self.parents.borrow_mut().clear();
        self.cache.borrow_mut().clear();
        self.scanned.borrow_mut().clear();
    }
    fn reconnect_root(&self, control: bool) -> Result<()> {
        self.reset_cache();
        if !self.device.online() {
            return Err(Offline.into());
        }
        if !self.recovery.path.is_empty() {
            let mut id = "DEVICE".to_string();
            for component in parse(&self.recovery.path)?.1 {
                let rows = self.device.enumerate(&id, control)?.0;
                let next = index(rows.into_iter().filter(|e| e.folder).collect())?;
                id = next
                    .get(&component.to_lowercase())
                    .ok_or(Offline)?
                    .id
                    .clone();
            }
            self.recovery.root.replace(Some(id));
        }
        Ok(())
    }
    pub(super) fn retry<T>(
        &self,
        key: &str,
        stage: &str,
        control: bool,
        mut work: impl FnMut() -> Result<T>,
    ) -> Result<T> {
        let label = || format!("[{stage}] {}\\{}", display(&self.recovery.path), key);
        if self
            .recovery
            .missing
            .borrow()
            .iter()
            .any(|p| key.starts_with(p))
        {
            return Err(Gone(key.into())).context(label());
        }
        let mut absence = None;
        for attempt in 0..=3 {
            if control {
                check()?
            }
            let result = if attempt == 0 {
                work()
            } else {
                wait(attempt - 1, control)?;
                self.reconnect_root(control).and_then(|_| work())
            };
            let err = match result {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };
            if control {
                check()?
            }
            if err.is::<Offline>()
                || err
                    .downcast_ref::<wpd::DeviceError>()
                    .is_some_and(|e| e.disconnected())
            {
                return Err(err.context(Offline)).context(label());
            }
            let missing = err.downcast_ref::<Gone>().map(|e| e.0.clone());
            if !err.is::<wpd::DeviceError>() && missing.is_none() {
                return Err(err).context(label());
            }
            if !self.device.online() {
                return Err(err.context(Offline)).context(label());
            }
            if let Some(path) = &missing {
                if absence.as_ref() == Some(path) {
                    if path.ends_with('\\') {
                        self.recovery.missing.borrow_mut().insert(path.clone());
                    }
                    return Err(err).context(label());
                }
            }
            absence = missing;
            if attempt == 3 {
                // A failed root probe is a device/session failure, not thousands of bad files.
                if self.device.enumerate(&self.root_id(), control).is_err() {
                    return Err(err.context(Offline)).context(label());
                }
                if err.is::<Gone>() {
                    anyhow::bail!("{} · 원본 위치 확인 실패", label())
                }
                return Err(err).with_context(|| format!("{} · 3회 재시도 실패", label()));
            }
            if control {
                state().file = format!("{} · 재시도 {}/3", label(), attempt + 1);
            }
        }
        unreachable!()
    }
    pub(super) fn required(&self, key: &str) -> Result<Entry> {
        if let Some(e) = self.find(key)? {
            return Ok(e);
        }
        let mut path = String::new();
        let mut parts = key.split('\\').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                break;
            }
            path.push_str(part);
            if self.find(&path)?.is_none() {
                path.push('\\');
                return Err(Gone(path).into());
            }
            path.push('\\');
        }
        Err(Gone(key.into()).into())
    }
    pub(super) fn listing(&self, prefix: &str, id: &str, control: bool) -> Result<Vec<Entry>> {
        let mut first = true;
        let mut attempts = 0;
        self.retry(prefix, "폴더 탐색", control, || {
            let current = if first {
                first = false;
                id.into()
            } else if prefix.is_empty() {
                self.root_id()
            } else {
                let name = prefix.trim_end_matches('\\');
                self.find_control(name, control)?
                    .filter(|e| e.folder)
                    .ok_or_else(|| Gone(prefix.into()))?
                    .id
            };
            attempts += 1;
            let (rows, errors) = self.device.enumerate(&current, control)?;
            if let Some((file, hr)) = errors.first() {
                if attempts < 4 || wpd::DeviceError(*hr).disconnected() || !self.device.online() {
                    return Err(wpd::DeviceError(*hr))
                        .with_context(|| format!("[항목 정보 조회] {prefix}{file}"));
                }
                for (file, hr) in errors {
                    self.recovery.problems.borrow_mut().push((
                        format!("{prefix}{file}"),
                        format!("[항목 정보 조회] 3회 재시도 실패 · 0x{hr:08X}"),
                    ));
                }
            }
            Ok(rows)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};
    #[derive(Default)]
    struct Faults {
        disconnected: Cell<bool>,
        reads: Cell<usize>,
        errors: Cell<usize>,
    }
    struct Mock(Rc<Faults>);
    fn item(name: &str, id: &str, dir: bool) -> Entry {
        Entry {
            name: name.into(),
            id: id.into(),
            folder: dir,
            size: 3,
            stamp: 133800000000000000,
            created: 0,
        }
    }
    impl wpd::Transport for Mock {
        fn online(&self) -> bool {
            !self.0.disconnected.get()
        }
        fn read(&self, parent: &str, _: bool) -> Result<Vec<Entry>> {
            if self.0.disconnected.get() {
                return Err(wpd::DeviceError(0x8007048fu32 as i32).into());
            }
            self.0.reads.set(self.0.reads.get() + 1);
            if parent != "root" {
                return Err(wpd::DeviceError(0x80004005u32 as i32).into());
            }
            Ok(vec![
                item("photo.jpg", "current", false),
                item("locked", "locked", true),
            ])
        }
        fn download(&self, id: &str, mut f: &File) -> Result<()> {
            if id == "old" || self.0.errors.get() > 0 {
                self.0.errors.set(self.0.errors.get().saturating_sub(1));
                return Err(wpd::DeviceError(0x80004005u32 as i32).into());
            }
            f.write_all(b"abc")?;
            Ok(())
        }
        fn create(&self, _: &str, _: &str, _: Option<&File>, _: u64) -> Result<Entry> {
            unreachable!()
        }
    }
    fn fixture() -> (Remote, Rc<Faults>) {
        let faults = Rc::new(Faults::default());
        (
            Remote {
                recovery: Recovery::default(),
                apple: false,
                root: "root".into(),
                device: Box::new(Mock(faults.clone())),
                cache: Default::default(),
                scanned: Default::default(),
                parents: Default::default(),
                capture: Default::default(),
            },
            faults,
        )
    }
    #[test]
    fn retries_missing_and_offline() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        let (remote, faults) = fixture();
        let tmp = tempfile::tempdir()?;
        let mut file = PendingFile {
            id: 1,
            key: "photo.jpg".into(),
            size: 3,
            modified: Some(133800000000000000),
        };
        remote
            .scanned
            .borrow_mut()
            .insert(file.key.clone(), item(&file.key, "old", false));
        faults.errors.set(3);
        let received = remote.receive(&file, tmp.path())?;
        assert_eq!(received.entry.id, "current");
        assert_eq!(faults.errors.get(), 0);
        faults.errors.set(5);
        let err = remote.receive(&file, tmp.path()).err().unwrap();
        assert_eq!(faults.errors.get(), 1);
        assert!(!err.is::<Offline>());
        assert!(format!("{err:#}").contains("photo.jpg"));
        assert!(format!("{err:#}").contains("0x80004005"));
        file.key = r"deleted\file.jpg".into();
        assert!(remote
            .receive(&file, tmp.path())
            .err()
            .unwrap()
            .is::<Gone>());
        let n = faults.reads.get();
        file.key = r"deleted\file2.jpg".into();
        assert!(remote
            .receive(&file, tmp.path())
            .err()
            .unwrap()
            .is::<Gone>());
        assert_eq!(n, faults.reads.get());
        file.key = "absent.jpg".into();
        assert!(remote
            .receive(&file, tmp.path())
            .err()
            .unwrap()
            .is::<Gone>());
        faults.disconnected.set(true);
        file.key = "photo.jpg".into();
        assert!(remote
            .receive(&file, tmp.path())
            .err()
            .unwrap()
            .is::<Offline>());
        Ok(())
    }
    #[test]
    fn scan_reports_failed_subfolder_and_retries() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        *state() = View::default();
        let (remote, _) = fixture();
        let mut c = db(Path::new(":memory:"))?;
        let phone = Phone(&remote, 3, 0);
        inc::refresh(&mut c, &phone, &View::default(), true)?;
        assert_eq!(state().total, 1);
        assert_eq!(state().scan_errors, 1);
        let path: String = c.query_row("SELECT path FROM scan_errors", [], |r| r.get(0))?;
        assert!(path.starts_with("locked"));
        assert!(state().synced.is_empty());
        Ok(())
    }
    #[test]
    fn archive_survives_phone_deletion_and_name_reuse() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        let tmp = tempfile::tempdir()?;
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir(&src)?;
        fs::create_dir(&dst)?;
        let file = src.join("photo.jpg");
        let path = tmp.path().join("test.sqlite");
        *state() = View {
            src: src.display().to_string(),
            dst: dst.display().to_string(),
            kinds: 3,
            ..Default::default()
        };
        fs::write(&file, b"abc")?;
        run(&path, "start")?;
        let c = db(&path)?;
        let old: String = c.query_row("SELECT out FROM files", [], |r| r.get(0))?;
        let modified = file.metadata()?.modified()?;
        c.execute("DELETE FROM versions", [])?;
        run(&path, "deep")?;
        assert_eq!(
            c.query_row("SELECT count(*) FROM versions", [], |r| r.get::<_, i64>(0))?,
            1
        );
        fs::remove_file(&file)?;
        run(&path, "update")?;
        assert_eq!(state().total, 0);
        fs::write(&file, b"def")?;
        File::options()
            .write(true)
            .open(&file)?
            .set_modified(modified)?;
        run(&path, "update")?;
        run(&path, "resume")?;
        assert_eq!(count(&dst, false)?, 2);
        c.execute("UPDATE job SET src='mtp://disconnected'", [])?;
        c.execute(
            "UPDATE roots SET ids=?",
            [format!("wpd:phone|{}", identity(&dst)?)],
        )?;
        *state() = restore(&c)?;
        run(&path, "deep")?;
        assert_eq!(restore(&c)?.issues, 0);
        fs::write(dst.join(old), "xyz")?;
        run(&path, "deep")?;
        assert_eq!(restore(&c)?.issues, 1);
        Ok(())
    }

    #[test]
    fn resume_after_disconnect_and_skip_deleted_files() -> Result<()> {
        let _guard = crate::TEST_LOCK.lock().unwrap();
        let _fixtures = crate::filter::tiny_fixtures();
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("test.sqlite");
        let dst = tmp.path().join("backup");
        fs::create_dir(&dst)?;
        let b = dst.canonicalize()?;
        let make_route = |remote| -> Result<Route> {
            Ok(Route {
                src: Some(remote),
                dst: None,
                a: PathBuf::new(),
                b: b.clone(),
                ids: "mock".into(),
                local_id: Some(identity(&b)?),
                _com: Com::init(false)?,
            })
        };
        let v = View {
            src: "mtp://test".into(),
            dst: dst.display().to_string(),
            kinds: 3,
            ..Default::default()
        };
        *state() = v.clone();
        let (remote, faults) = fixture();
        run_connected(&path, "start", db(&path)?, v, Some(make_route(remote)?))?;
        let c = db(&path)?;
        assert_eq!(restore(&c)?.copied, 1);
        c.execute("INSERT INTO files(path,status,batch,size,modified) SELECT 'gone.jpg',0,batch,size,modified FROM files WHERE id=1",[])?;
        c.execute("UPDATE files SET status=0 WHERE id=1", [])?;
        *state() = restore(&c)?;
        faults.disconnected.set(true);
        let (mut remote, _) = fixture();
        remote.device = Box::new(Mock(faults));
        let initial = state().clone();
        let error = run_connected(
            &path,
            "resume",
            db(&path)?,
            initial,
            Some(make_route(remote)?),
        )
        .unwrap_err();
        assert!(error.is::<Offline>());
        assert!(format!("{error:#}").contains("photo.jpg"));
        let saved = restore(&c)?;
        assert_eq!(saved.total, 2);
        assert_eq!(saved.copied + saved.errors + saved.missing, 0);
        *state() = saved.clone();
        run_connected(
            &path,
            "resume",
            db(&path)?,
            saved,
            Some(make_route(fixture().0)?),
        )?;
        let done = restore(&c)?;
        assert_eq!(
            (done.phase.as_str(), done.skipped, done.missing, done.errors),
            ("완료", 1, 1, 0)
        );
        assert_eq!(count(&dst, false)?, 1);
        c.execute("UPDATE files SET status=0 WHERE id=1", [])?;
        let (bad, failures) = fixture();
        failures.errors.set(4);
        let saved = restore(&c)?;
        *state() = saved.clone();
        run_connected(&path, "resume", db(&path)?, saved, Some(make_route(bad)?))?;
        let saved = restore(&c)?;
        assert_eq!((saved.errors, saved.missing), (1, 1));
        let msg: String =
            c.query_row("SELECT error FROM files WHERE status=3", [], |r| r.get(0))?;
        assert!(msg.contains("photo.jpg") && msg.contains("3회 재시도") && msg.contains("수신"));
        *state() = saved.clone();
        run_connected(
            &path,
            "retry",
            db(&path)?,
            saved,
            Some(make_route(fixture().0)?),
        )?;
        assert_eq!(restore(&c)?.errors, 0);
        *state() = View::default();
        Ok(())
    }
}
