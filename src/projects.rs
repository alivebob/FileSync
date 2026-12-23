use super::{db, msg, restore, View, DB, STATE};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{path::PathBuf, sync::Mutex, time::Duration};

pub static CURRENT: Mutex<i64> = Mutex::new(0);
pub fn file(id: i64) -> PathBuf {
    DB.get().unwrap().join(if id == 1 {
        "jobs.sqlite".into()
    } else {
        format!("project-{id}.sqlite")
    })
}
fn catalog() -> Result<Connection> {
    Ok(Connection::open(DB.get().unwrap().join("projects.sqlite"))?)
}
pub fn init() -> Result<()> {
    let mut c = catalog()?;
    let t = c.transaction()?;
    t.execute_batch("CREATE TABLE IF NOT EXISTS projects(id INTEGER PRIMARY KEY AUTOINCREMENT,name TEXT UNIQUE COLLATE NOCASE);
 CREATE TABLE IF NOT EXISTS session(slot INTEGER PRIMARY KEY,opened INTEGER);")?;
    if t.query_row("SELECT count(*) FROM session", [], |r| r.get::<_, i64>(0))? == 0 {
        let old = file(1).is_file() && !restore(&db(&file(1))?)?.src.is_empty();
        if old {
            t.execute("INSERT INTO projects(id,name) VALUES(1,'기존 백업')", [])?;
        }
        t.execute("INSERT INTO session VALUES(1,?)", [if old { 1 } else { 0 }])?;
    }
    let id = t.query_row("SELECT opened FROM session", [], |r| r.get::<_, i64>(0))?;
    t.commit()?;
    *CURRENT.lock().unwrap() = id;
    *STATE.lock().unwrap() = load(id)?;
    Ok(())
}
fn load(id: i64) -> Result<View> {
    if id == 0 {
        return Ok(View::default());
    }
    restore(&db(&file(id))?)
}
#[derive(serde::Serialize)]
pub struct Project {
    id: i64,
    name: String,
    view: View,
}
#[derive(serde::Serialize)]
pub struct Workspace {
    opened: i64,
    items: Vec<Project>,
    draft: Option<View>,
}
fn read_draft(id: i64) -> Result<Option<View>> {
    if id == 0 {
        return Ok(None);
    }
    let c = db(&file(id))?;
    Ok(c.query_row(
        "SELECT src,dst,created,total,target,kinds,moving FROM draft",
        [],
        |r| {
            Ok(View {
                src: r.get(0)?,
                dst: r.get(1)?,
                created: r.get(2)?,
                total: r.get(3)?,
                target: r.get(4)?,
                kinds: r.get(5)?,
                moving: r.get(6)?,
                ..Default::default()
            })
        },
    )
    .optional()?)
}
#[tauri::command]
pub fn configure(
    id: i64,
    src: String,
    dst: String,
    created: u8,
    total: u64,
    target: u64,
    clear: bool,
    kinds: u8,
    moving: bool,
) -> Result<(), String> {
    let current = CURRENT.try_lock().map_err(|_| "전환 중")?;
    if id == 0 || id != *current || STATE.lock().unwrap().active {
        return Err("프로젝트 상태가 변경되었습니다".into());
    }
    let c = db(&file(id)).map_err(msg)?;
    if clear {
        c.execute("DELETE FROM draft", [])
    } else {
        c.execute(
            "INSERT OR REPLACE INTO draft(slot,src,dst,created,total,target,kinds,moving) VALUES(1,?,?,?,?,?,?,?)",
            params![src, dst, created, total, target, kinds,moving],
        )
    }
    .map_err(msg)?;
    Ok(())
}
pub fn change(op: &str, id: i64, name: &str) -> Result<Workspace> {
    let mut current = CURRENT.lock().unwrap();
    let mut c = catalog()?;
    let name = name.trim();
    if matches!(op, "create" | "rename") {
        ensure!(
            !name.is_empty() && name.chars().count() <= 60,
            "프로젝트 이름을 1~60자로 입력하세요"
        );
        ensure!(
            !c.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE name=? AND id<>?)",
                params![name, if op == "rename" { id } else { 0 }],
                |r| r.get::<_, bool>(0)
            )?,
            "같은 이름의 프로젝트가 있습니다"
        );
    }
    if matches!(op, "open" | "rename") {
        ensure!(
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?)",
                [id],
                |r| r.get::<_, bool>(0)
            )?,
            "프로젝트를 찾을 수 없습니다"
        );
    }
    match op {
        "create" | "open" | "close" | "remove" => {
            if op != "remove" || id == *current {
                let mut s = STATE.lock().unwrap();
                if s.active {
                    s.stopping = true;
                    s.paused = false;
                }
            }
            while (op != "remove" || id == *current) && STATE.lock().unwrap().active {
                std::thread::sleep(Duration::from_millis(30))
            }
            let t = c.transaction()?;
            let next = match op {
                "create" => {
                    t.execute("INSERT INTO projects(name) VALUES(?)", [name])?;
                    t.last_insert_rowid()
                }
                "close" => 0,
                "remove" => {
                    ensure!(
                        t.execute("DELETE FROM projects WHERE id=?", [id])? == 1,
                        "프로젝트를 찾을 수 없습니다"
                    );
                    if *current == id {
                        0
                    } else {
                        *current
                    }
                }
                _ => id,
            };
            let keep = op == "remove" && id != *current;
            let v = if keep { None } else { Some(load(next)?) };
            t.execute("UPDATE session SET opened=?", [next])?;
            t.commit()?;
            if let Some(v) = v {
                *STATE.lock().unwrap() = v;
            }
            *current = next;
            if op == "remove" {
                let path = file(id);
                for suffix in ["-wal", "-shm", "-journal", ""] {
                    let mut p = path.as_os_str().to_owned();
                    p.push(suffix);
                    match std::fs::remove_file(&p) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => eprintln!("{e}"),
                    }
                }
            }
        }
        "rename" => {
            c.execute("UPDATE projects SET name=? WHERE id=?", params![name, id])?;
        }
        "list" => {}
        _ => anyhow::bail!("지원하지 않는 동작"),
    }
    let mut items = vec![];
    for row in c
        .prepare("SELECT id,name FROM projects ORDER BY id DESC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    {
        let (id, name) = row?;
        let view = if id == *current {
            STATE.lock().unwrap().clone()
        } else {
            load(id)?
        };
        items.push(Project { id, name, view });
    }
    let draft = if STATE.lock().unwrap().active {
        None
    } else {
        read_draft(*current)?
    };
    Ok(Workspace {
        opened: *current,
        items,
        draft,
    })
}
#[tauri::command]
pub async fn projects(op: String, id: i64, name: String) -> Result<Workspace, String> {
    tauri::async_runtime::spawn_blocking(move || change(&op, id, &name).map_err(msg))
        .await
        .map_err(msg)?
}
#[test]
fn project_lifecycle() -> Result<()> {
    let _serial = super::TEST_LOCK.lock().unwrap();
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let src = root.join("source");
    let dst = root.join("target");
    std::fs::create_dir(&src)?;
    std::fs::create_dir(&dst)?;
    for i in 0..100 {
        std::fs::write(src.join(i.to_string()), [7; 16384])?;
    }
    DB.set(root.to_owned()).unwrap();
    let a = src.display().to_string();
    let b = dst.display().to_string();
    *STATE.lock().unwrap() = View {
        kinds: 63,
        src: a.clone(),
        dst: b.clone(),
        ..Default::default()
    };
    super::run(&file(1), "start")?;
    init()?;
    assert_eq!(change("list", 0, "")?.items[0].view.copied, 100);
    let second = change("create", 0, "두 번째")?.opened;
    assert!(change("create", 0, "두 번째").is_err());
    let new_dst = root.join("new");
    std::fs::create_dir(&new_dst)?;
    let d = new_dst.display().to_string();
    configure(second, a.clone(), d.clone(), 2, 100, 0, false, 12, true).unwrap();
    change("close", 0, "")?;
    init()?;
    assert_eq!(change("list", 0, "")?.opened, 0);
    let draft = change("open", second, "")?.draft.unwrap();
    assert_eq!(draft.kinds, 12);
    assert!(draft.moving);
    assert_eq!(draft.dst, d);
    super::action(second, "start".into(), a.clone(), d.clone(), 2, 63, false).unwrap();
    let wait = std::time::Instant::now();
    loop {
        let s = super::snapshot();
        if s.copied > 0 {
            break;
        }
        ensure!(s.active && wait.elapsed().as_secs() < 20, "{:?}", s.message);
        std::thread::sleep(Duration::from_millis(2));
    }
    super::action(second, "pause".into(), a.clone(), d.clone(), 2, 63, false).unwrap();
    change("close", 0, "")?;
    let saved = load(second)?;
    assert!(saved.copied > 0 && saved.copied < 100);
    assert_eq!(saved.phase, "중지됨");
    assert_eq!(load(1)?.copied, 100);
    init()?;
    change("open", second, "")?;
    super::action(second, "resume".into(), a, d, 2, 63, false).unwrap();
    while super::snapshot().active {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(load(second)?.copied, 100);
    change("rename", second, "변경")?;
    assert_eq!(change("remove", second, "")?.items.len(), 1);
    assert!(!file(second).exists());
    assert_eq!(std::fs::read_dir(&new_dst)?.count(), 1);
    assert_eq!(super::count(&new_dst, false)?, 100);
    assert_eq!(super::count(&src, false)?, 100);
    change("open", 1, "")?;
    assert_eq!(super::snapshot().copied, 100);
    Ok(())
}
