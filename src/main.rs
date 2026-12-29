#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod capture;
mod engine;
mod filter;
mod projects;
use engine::*;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use tauri::Manager;
static DB: OnceLock<PathBuf> = OnceLock::new();
fn msg(e: impl std::fmt::Display) -> String {
    e.to_string()
}
#[tauri::command]
fn snapshot() -> View {
    STATE.lock().unwrap().clone()
}
#[tauri::command]
async fn pick(window: tauri::Window) -> Result<Option<String>, String> {
    let owner = window.hwnd().map_err(msg)?.0 as usize;
    tauri::async_runtime::spawn_blocking(move || {
        std::thread::spawn(move || mtp::pick(owner).map_err(msg))
            .join()
            .map_err(|_| "폴더 선택 실패".to_string())?
    })
    .await
    .map_err(msg)?
}
#[tauri::command]
async fn phone_info(folder: String) -> Result<mtp::phone::Profile, String> {
    tauri::async_runtime::spawn_blocking(move || mtp::phone::describe(&folder).map_err(msg))
        .await
        .map_err(msg)?
}
#[tauri::command]
async fn browse_mtp(
    folder: String,
) -> Result<Vec<(String, String, Option<mtp::phone::Profile>)>, String> {
    tauri::async_runtime::spawn_blocking(move || mtp::browse(&folder).map_err(msg))
        .await
        .map_err(msg)?
}
#[tauri::command]
async fn inspect(folder: String, source: bool) -> Result<[u64; 6], String> {
    tauri::async_runtime::spawn_blocking(move || {
        if source && filter::excluded_source(&folder) {
            return Err(".thumbnails 폴더는 백업에서 제외됩니다. 다른 소스를 선택하세요.".into());
        }
        if mtp::is(&folder) {
            mtp::inspect(&folder, source).map_err(msg)
        } else if !source {
            count(Path::new(&folder), false)
                .map(|n| [n, 0, 0, 0, 0, 0])
                .map_err(msg)
        } else {
            inspect_counts(Path::new(&folder)).map_err(msg)
        }
    })
    .await
    .map_err(msg)?
}
#[tauri::command]
fn action(
    id: i64,
    mode: String,
    src: String,
    dst: String,
    created: u8,
    kinds: u8,
    moving: bool,
) -> Result<(), String> {
    let current = projects::CURRENT
        .try_lock()
        .map_err(|_| "프로젝트 전환 중")?;
    if id <= 0 || *current != id {
        return Err("프로젝트가 닫혔습니다".into());
    }
    let path = projects::file(id);
    let mut s = STATE.lock().unwrap();
    match mode.as_str() {
        "pause" if s.active => {
            s.paused = !s.paused;
            return Ok(());
        }
        "stop" if s.active => {
            s.stopping = true;
            s.paused = false;
            return Ok(());
        }
        "sync" | "verify" | "deep" if !s.active && !s.phase.is_empty() => {}
        "start" | "resume" | "retry" if !s.active => {}
        _ => return Err("현재 상태에서 실행할 수 없습니다".into()),
    }
    if mode == "start" && moving && (mtp::is(&src) || mtp::is(&dst)) {
        return Err("휴대폰은 복사만 지원합니다".into());
    }
    if mode == "start" {
        if !(1..=filter::ALL).contains(&kinds) {
            return Err("파일 종류를 선택하세요".into());
        }
        *s = View {
            src,
            dst,
            created,
            kinds,
            moving,
            ..Default::default()
        }
    }
    s.active = true;
    s.message.clear();
    s.phase = if mode == "verify" || mode == "deep" {
        "백업 검증 중"
    } else {
        if matches!(mode.as_str(), "start" | "sync") {
            "소스 업데이트 중"
        } else {
            "작업 준비 중"
        }
    }
    .into();
    s.bytes = 0;
    s.rate = 0.;
    s.eta = 0.;
    std::thread::spawn(move || {
        let result = run(&path, &mode);
        let saved = db(&path).and_then(|c| restore(&c));
        let mut s = STATE.lock().unwrap();
        match saved {
            Ok(v) => {
                *s = v;
                if let Err(e) = result {
                    s.message = format!("{e:#}");
                }
            }
            Err(e) => {
                s.message = format!("기록 읽기 실패 · {e:#}");
                s.phase = "중지됨".into();
            }
        }
        s.active = false;
        s.paused = false;
        s.stopping = false;
        s.file.clear();
    });
    Ok(())
}
#[tauri::command]
async fn errors(
    export: bool,
    offset: u64,
    verification: bool,
) -> Result<Vec<(String, String)>, String> {
    let path = projects::file(*projects::CURRENT.lock().unwrap());
    let target = if export {
        let Some(f) = rfd::AsyncFileDialog::new()
            .set_file_name("FileSync-errors.csv")
            .save_file()
            .await
        else {
            return Ok(vec![]);
        };
        Some(f.path().to_owned())
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move||->anyhow::Result<_>{
 let c=db(&path)?;
 let mut q=c.prepare(if verification{"SELECT job.src,files.path,issues.reason FROM issues LEFT JOIN versions v ON issues.id<0 AND v.rowid=-issues.id JOIN files ON files.id=coalesce(v.file_id,issues.id),job ORDER BY issues.id LIMIT ? OFFSET ?"}else{"SELECT job.src,files.path,error FROM files,job WHERE status IN(3,4) AND batch=coalesce((SELECT batch FROM cycle),0) UNION ALL SELECT job.src,scan_errors.path,reason FROM scan_errors,job ORDER BY 2 LIMIT ? OFFSET ?"})?;
 let rows=q.query_map(rusqlite::params![if export{-1}else{100},offset],|r|Ok((Path::new(&mtp::recovery::display(&r.get::<_,String>(0)?)).join(r.get::<_,String>(1)?).display().to_string(),r.get::<_,String>(2)?)))?;
 let mut list=vec![];
 if let Some(p)=target{
 let mut f=std::fs::File::create_new(p)?;
 writeln!(f,"\u{feff}파일,오류")?;
 for row in rows{let(a,b)=row?;writeln!(f,"\"{}\",\"'{}\"",a.replace('"',"\"\""),b.replace('"',"\"\""))?;}
 }else{for row in rows{list.push(row?)}}
 Ok(list)
 }).await.map_err(msg)?.map_err(msg)
}
fn main() {
    tauri::Builder::default()
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let mut s = STATE.lock().unwrap();
                if s.active {
                    api.prevent_close();
                    s.stopping = true;
                    s.paused = false;
                    let w = window.clone();
                    std::thread::spawn(move || {
                        while STATE.lock().unwrap().active {
                            std::thread::sleep(std::time::Duration::from_millis(50))
                        }
                        let _ = w.destroy();
                    });
                }
            }
        })
        .setup(|app| {
            let dir = app.path().app_local_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let lock = std::fs::File::options()
                .create(true)
                .write(true)
                .open(dir.join("instance.lock"))?;
            if lock.try_lock().is_err() {
                rfd::MessageDialog::new()
                    .set_description("FileSync가 이미 실행 중입니다.")
                    .show();
                std::process::exit(0)
            }
            app.manage(lock);
            DB.set(dir).unwrap();
            projects::init()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            projects::projects,
            projects::configure,
            snapshot,
            pick,
            browse_mtp,
            phone_info,
            inspect,
            action,
            errors
        ])
        .run(tauri::generate_context!())
        .expect("FileSync");
}

#[cfg(test)]
static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
