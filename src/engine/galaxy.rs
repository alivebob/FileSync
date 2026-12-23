use super::*;
// Read-only on the device. Only aggregate results and content fingerprints
// are printed. The PC destination is a disposable directory on this volume.
#[test]
#[ignore = "requires a connected Galaxy S25 with a DCIM/Camera folder"]
fn galaxy_speed() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    *state() = View::default();
    let _com = Com::init(false)?;
    let devices = wpd::list()?;
    let dev = devices
        .iter()
        .find(|d| {
            d.name.to_ascii_lowercase().contains("s25")
                || Device::open(&d.id, false)
                    .is_ok_and(|p| p.properties().model.to_lowercase().starts_with("sm-s93"))
        })
        .context("S25 not connected")?;
    let root = uri(dev);
    let mut camera = None;
    for (_, store, _) in browse(&root)? {
        if let Some((_, dcim, _)) = browse(&store)?
            .into_iter()
            .find(|(n, _, _)| n.eq_ignore_ascii_case("dcim"))
        {
            if let Some((_, c, _)) = browse(&dcim)?
                .into_iter()
                .find(|(n, _, _)| n.eq_ignore_ascii_case("camera"))
            {
                camera = Some(c);
                break;
            }
        }
    }
    let camera = camera.context("unlock S25 and enable USB file transfer")?;
    let tmp = tempfile::tempdir_in(std::env::current_dir()?.join("target"))?;
    let dst = tmp.path().canonicalize()?;
    let v = View {
        src: camera.clone(),
        dst: dst.display().to_string(),
        kinds: 3,
        created: 2,
        ..Default::default()
    };
    let r = Remote::open(&camera, false, true)?;
    println!("S25 connected, enumerating camera");
    let t = Instant::now();
    let rows = r.device.read(&r.root, true)?;
    println!("enumeration {:.3}s", t.elapsed().as_secs_f64());
    let map = index(rows)?;
    let mut entries: Vec<_> = map.values().filter(|e| !e.folder && e.size > 0).collect();
    entries.sort_by_key(|e| &e.name);
    let mut samples = vec![];
    for (kind, max, limit) in [(1, 40, 128u64), (2, 2, 160)] {
        let mut total = 0;
        let mut group = vec![];
        for e in &entries {
            if crate::filter::kind(Path::new(&e.name)) != kind || total + e.size > limit * 1048576 {
                continue;
            }
            total += e.size;
            group.push(PendingFile {
                id: group.len() as i64,
                key: e.name.clone(),
                size: e.size,
                modified: Some(e.stamp),
            });
            if group.len() == max {
                break;
            }
        }
        if !group.is_empty() {
            samples.push((kind, total, group));
        }
    }
    ensure!(!samples.is_empty(), "no samples");
    r.cache.borrow_mut().insert(r.root.clone(), map);
    let route = Route {
        src: Some(r),
        dst: None,
        a: PathBuf::new(),
        b: dst.clone(),
        ids: String::new(),
        local_id: Some(identity(&dst)?),
        _com: Com::init(false)?,
    };
    for (kind, total, group) in samples {
        for pass in 0..2 {
            let mut fingerprint = blake3::Hasher::new();
            *state() = View::default();
            let start = Instant::now();
            let mut outputs = vec![];
            for chunk in group.chunks(4) {
                let results = route.transfers(&v, chunk);
                for (_, result) in results {
                    let (status, path, digest) = result?;
                    ensure!(status == 1 + pass, "unexpected status");
                    fingerprint.update(digest.as_bytes());
                    outputs.push((path, digest));
                }
            }
            let secs = start.elapsed().as_secs_f64();
            println!("downloaded={} bytes", state().download_bytes);
            println!("kind={kind} pass={pass} files={} bytes={total} time={secs:.3} MiB/s={:.3} fingerprint={} ",group.len(),total as f64/1048576./secs,&fingerprint.finalize().to_hex()[..16]);
            for (path, digest) in outputs {
                ensure!(
                    hash(File::open(path)?)?.to_string() == digest,
                    "digest mismatch"
                );
            }
        }
    }
    Ok(())
}
