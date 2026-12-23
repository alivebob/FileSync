use super::*;

fn timed_run(path: &Path, mode: &str) -> Result<View> {
    let start = Instant::now();
    state().bytes = 0;
    run(path, mode)?;
    let v = restore(&db(path)?)?;
    println!("{mode} {:.3}s seen={} queue={} new={} changed={} copied={} skipped={} errors={} bytes={} DB={}",start.elapsed().as_secs_f64(),v.seen,v.total,v.added,v.changed,v.copied,v.skipped,v.errors,state().bytes,path.metadata()?.len());
    if v.moving {
        assert_eq!(state().bytes, 0);
    }
    *state() = v.clone();
    Ok(v)
}
#[test]
#[ignore = "requires generated data in target/qa-incremental"]
fn benchmark_incremental() -> Result<()> {
    let _serial = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let root = std::env::current_dir()?.join("target/qa-incremental");
    let a = root.join("src");
    let b = root.join("dst");
    let path = root.join("test.sqlite");
    ensure!(
        !path.exists() && count(&a, false)? == 100000 && count(&b, false)? == 0,
        "use a fresh generated fixture"
    );
    *state() = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        kinds: 3,
        ..Default::default()
    };
    let first = timed_run(&path, "start")?;
    assert_eq!(first.copied, 100000);
    for _ in 0..3 {
        assert_eq!(timed_run(&path, "update")?.total, 0);
    }
    for i in 0..150 {
        fs::write(a.join(format!("plus{i}.jpg")), format!("added{i}"))?;
    }
    for i in 1..=25 {
        fs::write(
            a.join(format!(
                "0/IMG_{i}.{}",
                if i % 5 == 0 { "mp4" } else { "jpg" }
            )),
            format!("changed{i}"),
        )?;
    }
    let v = timed_run(&path, "update")?;
    assert_eq!((v.added, v.changed, v.total), (150, 25, 175));
    let v = timed_run(&path, "resume")?;
    assert_eq!(v.copied, 175);
    assert_eq!(count(&b, false)?, 100175);
    assert_eq!(timed_run(&path, "update")?.total, 0);
    Ok(())
}

#[test]
#[ignore = "performance comparison on local volume"]
fn sample_transfers() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let root = tempfile::tempdir_in(std::env::current_dir()?.join("target"))?;
    let a = root.path().join("in");
    fs::create_dir(&a)?;
    for i in 0..400 {
        fs::write(a.join(format!("photo{i}.jpg")), [1u8; 1024])?;
    }
    for moving in [false, true] {
        let b = root.path().join(moving.to_string());
        fs::create_dir(&b)?;
        *state() = View {
            src: a.display().to_string(),
            dst: b.display().to_string(),
            kinds: 3,
            moving,
            ..Default::default()
        };
        let t = Instant::now();
        run(&root.path().join(format!("{moving}.db")), "start")?;
        let result = state().clone();
        println!(
            "move={moving} 400 files {:?}, bytes={}, errors={}",
            t.elapsed(),
            result.bytes,
            result.errors
        );
        assert_eq!(state().copied, 400);
        assert_eq!(count(&b, false)?, 400);
    }
    Ok(())
}

#[test]
#[ignore = "run after benchmark_incremental"]
fn benchmark_final_delta() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let root = std::env::current_dir()?.join("target/qa-incremental");
    let a = root.join("src");
    let b = root.join("dst");
    let path = root.join("test.sqlite");
    ensure!(path.is_file(), "missing fixture");
    let saved = restore(&db(&path)?)?;
    ensure!(
        !saved.moving
            && Path::new(&saved.src) == a
            && Path::new(&saved.dst) == b
            && saved.total == 0
            && saved.seen == 100150
            && count(&b, false)? == 100175,
        "unexpected benchmark state"
    );
    *state() = saved;
    for _ in 0..3 {
        assert_eq!(timed_run(&path, "update")?.total, 0);
        assert_eq!(state().bytes, 0);
    }
    for i in 0..150 {
        File::create_new(a.join(format!("round2-{i}.jpg")))?
            .write_all(format!("round2-{i}").as_bytes())?;
    }
    for i in 1001u32..=1025 {
        let f = a.join(format!(
            "1/IMG_{i}.{}",
            if i % 5 == 0 { "mp4" } else { "jpg" }
        ));
        let mut expected = [88u8; 1024];
        expected[..4].copy_from_slice(&i.to_le_bytes());
        ensure!(fs::read(&f)? == expected, "unexpected input");
        fs::write(f, format!("changed-{i}"))?;
    }
    let v = timed_run(&path, "update")?;
    assert_eq!(
        (v.added, v.changed, v.total, v.seen),
        (150, 25, 175, 100300)
    );
    let v = timed_run(&path, "resume")?;
    assert_eq!((v.copied, v.errors, v.target), (175, 0, 100350));
    assert_eq!(count(&b, false)?, 100350);
    assert_eq!(timed_run(&path, "update")?.total, 0);
    Ok(())
}

#[test]
fn recover_uncommitted_renames() -> Result<()> {
    let _guard = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let root = tempfile::tempdir()?;
    let a = root.path().join("src");
    let b = root.path().join("dst");
    let path = root.path().join("db");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    *state() = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        moving: true,
        kinds: 3,
        ..Default::default()
    };
    run(&path, "start")?;
    for i in 0..5 {
        fs::write(a.join(format!("{i}.jpg")), [i])?;
    }
    run(&path, "update")?;
    {
        let mut c = db(&path)?;
        let group = pending(&c, true)?;
        let (src, dst) = roots(&state().clone().src, &b.display().to_string(), &path)?;
        let ids = format!("{}-{}", identity(&src)?, identity(&dst)?);
        let moved = direct_group(&mut c, &group, &LocalSource(src, 3), &dst, 0, &ids)?;
        assert_eq!(moved.len(), 5);
        // Simulate process exit before recording the results.
    }
    *state() = restore(&db(&path)?)?;
    run(&path, "resume")?;
    let v = restore(&db(&path)?)?;
    assert_eq!((v.copied, v.errors, v.target), (5, 0, 5));
    assert_eq!(count(&a, false)?, 0);
    assert_eq!(count(&b, false)?, 5);
    Ok(())
}

#[test]
#[ignore = "generate and directly move 100000 small files on the local volume"]
fn benchmark_native_move() -> Result<()> {
    let _serial = crate::TEST_LOCK.lock().unwrap();
    let _fixtures = crate::filter::tiny_fixtures();
    let root = std::env::current_dir()?.join("target/qa-native-move");
    fs::create_dir(&root)?;
    let a = root.join("src");
    let b = root.join("dst");
    let path = root.join("move.sqlite");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let mut data = [88u8; 1024];
    for d in 0..100u32 {
        let dir = a.join(d.to_string());
        fs::create_dir(&dir)?;
        for i in d * 1000..(d + 1) * 1000 {
            data[..4].copy_from_slice(&i.to_le_bytes());
            File::create_new(dir.join(format!(
                "IMG_{i}.{}",
                if i % 5 == 0 { "mp4" } else { "jpg" }
            )))?
            .write_all(&data)?;
        }
    }
    let sample = identity(&a.join("0/IMG_1.jpg"))?;
    *state() = View {
        src: a.display().to_string(),
        dst: b.display().to_string(),
        moving: true,
        kinds: 3,
        ..Default::default()
    };
    let v = timed_run(&path, "start")?;
    assert_eq!((v.copied, v.errors, v.target), (100000, 0, 100000));
    assert_eq!(count(&a, false)?, 0);
    assert_eq!(count(&b, false)?, 100000);
    let out: String = db(&path)?.query_row(
        "SELECT out FROM files WHERE path LIKE '%IMG_1.jpg' LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(sample, identity(&b.join(out))?);
    assert_eq!(timed_run(&path, "update")?.total, 0);
    Ok(())
}
