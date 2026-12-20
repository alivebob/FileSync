import React,{useState,useEffect} from 'react'
import {createRoot} from 'react-dom/client'
import {ArrowRightLeft,FolderOpen,FolderInput,CalendarDays,Play,Pause,Square,RotateCw,Download,Plus,Pencil,Trash2,ChevronRight,AlertCircle,CheckCircle2,ArrowDown,HardDrive,X} from 'lucide-react'
import './style.css'
const call=(cmd:string,data={})=>(window as any).__TAURI__.core.invoke(cmd,data)
const fmt=(n:number)=>n?.toLocaleString('ko-KR')??'—'
function Workspace(){
 const [workspace,update]=useState<any>({opened:0,items:[]}),[s,set]=useState<any>({}),[dialog,prompt]=useState<any>(null),[name,type]=useState(''),[error,fail]=useState(''),[loading,lock]=useState(false)
 const guard=React.useRef(false),epoch=React.useRef(0)
 const current=workspace.items.find((p:any)=>p.id===workspace.opened)
 async function change(op:string,id=0){
 if(guard.current)return
 guard.current=true;epoch.current++;lock(true);fail('')
 try{const data=await call('projects',{op,id,name:name.trim()})
 update(data);set(data.items.find((p:any)=>p.id===data.opened)?.view||{});prompt(null)}
 catch(e){fail(String(e))}
 finally{guard.current=false;lock(false)}
 }
 useEffect(()=>{change('list');let running=false
 const tick=async()=>{if(guard.current||running)return
 const n=epoch.current;running=true
 try{const view=await call('snapshot');if(epoch.current===n)set(view)}catch(e){fail(String(e))}finally{running=false}}
 const id=setInterval(tick,250);return()=>clearInterval(id)},[])
 function modal(op:string,item?:any){fail('');type(item?.name||'');prompt({op,item})}
 const create=<button className="primary w-full" onClick={()=>modal('create')}><Plus/>프로젝트 추가</button>
 return <div className="shell">
 <aside>
 <header className="flex items-center gap-3"><i><ArrowRightLeft/></i><b className="text-2xl tracking-tight">FileSync</b></header>
 {create}
 <div className="flex justify-between px-2 mt-7 mb-2"><small>프로젝트</small><small>{workspace.items.length}</small></div>
 <nav>{workspace.items.map((item:any)=>{
 const active=item.id===workspace.opened,v=active?s:item.view
 const n=v.copied+v.skipped+v.errors
 const label=v.stopping?'중지 중':v.paused?'일시정지':v.phase||'준비'
 return <div className={'project '+(active?'selected':'')} key={item.id}>
 <button className="open" title={item.name} onClick={()=>!active&&change('open',item.id)}>
 <FolderOpen/><div className="min-w-0 flex-1"><div className="truncate">{item.name}</div><small>{label}{v.total?' · '+(100*n/v.total).toFixed(1)+'%':''}{v.errors?' · 오류 '+v.errors:''}</small></div></button>
 <button className="remove" title={item.name+' 제거'} aria-label={item.name+' 제거'} onClick={()=>modal('remove',item)}><Trash2/></button>
 </div>})}</nav>
 <small className="flex items-center gap-2 mt-auto pt-4"><HardDrive size={16}/> 로컬 백업</small>
 </aside>
 <div className="content">
 {error&&!dialog&&<p role="alert" className="text-red-600 p-3">{error}</p>}
 {current?<Job key={current.id} id={current.id} s={s} set={set} initial={workspace.draft} title={<header className="flex items-center gap-3 mb-5"><h1 title={current.name} className="text-2xl font-bold truncate">{current.name}</h1><button className="icon" aria-label="이름 변경" title="이름 변경" onClick={()=>modal('rename',current)}><Pencil/></button><button className="ml-auto shrink-0" title="진행 중인 작업을 중지하고 저장합니다" onClick={()=>change('close')}><X/>프로젝트 닫기</button></header>}/>:<div className="empty"><FolderOpen size={48}/><h1 className="text-xl font-bold mt-5 mb-2">{workspace.items.length?'프로젝트를 선택하세요':'첫 프로젝트를 추가하세요'}</h1><p className="text-slate-500 mb-6">{workspace.items.length?'왼쪽 목록에서 저장된 작업을 다시 열 수 있습니다.':'프로젝트별로 폴더와 작업 상태를 저장합니다.'}</p><div>{create}</div></div>}
 </div>
 {dialog&&<div className="overlay"><form onSubmit={e=>{e.preventDefault();change(dialog.op,dialog.item?.id)}} onKeyDown={e=>{if(e.key==='Escape'){prompt(null);fail('')}}}>
 <h2 className="text-lg font-bold mb-4">{dialog.op==='remove'?'프로젝트 제거':dialog.op==='rename'?'이름 변경':'프로젝트 추가'}</h2>
 {dialog.op==='remove'?<p className="break-all"><b>‘{name}’</b> 프로젝트와 작업 기록을 제거할까요?<br/>원본과 복사한 파일은 유지됩니다.</p>:<label>프로젝트 이름<input autoFocus maxLength={60} value={name} onChange={e=>type(e.target.value)} placeholder="예: 가족 사진 백업"/></label>}
 {s.active&&(dialog.op==='create'||(dialog.op==='remove'&&dialog.item.id===current?.id))&&<p className="mt-3 text-amber-700">현재 복사 작업이 중지됩니다.</p>}
 {error&&<p className="text-red-600 mt-3">{error}</p>}
 <div className="flex gap-2 mt-6 justify-end"><button type="button" onClick={()=>{prompt(null);fail('')}}>취소</button><button className={dialog.op==='remove'?'danger':'primary'} disabled={!name.trim()}>{dialog.op==='remove'?'제거':dialog.op==='create'?'추가':'저장'}</button></div>
 </form></div>}
 {loading&&<div className="overlay"><section className="px-6 py-4">{s.active?'작업 중지 및 저장 중…':'프로젝트 불러오는 중…'}</section></div>}
 </div>
}
function Job({id,s,set,initial,title}:any){
 const [draft,edit]=useState<any>(initial),[notice,warn]=useState(''),[rows,show]=useState<any>(null),[page,go]=useState(0)
 const latest=React.useRef<any>(initial)
 function save(v:any){
 latest.current=v;edit(v)
 return call('configure',{id,clear:!v,src:v?.src||'',dst:v?.dst||'',created:!!v?.created,total:v?.total||0,target:v?.target||0}).catch((e:any)=>warn(String(e)))
 }
 const d=draft??s, busy=s.active, config=!!draft||!s.phase, done=(d.copied||0)+(d.skipped||0)+(d.errors||0),pct=d.total?100*done/d.total:d.phase==='완료'?100:0
 const choose=async(k:string)=>{
 const p=await call('pick');if(!p)return
 const key=k==='src'?'total':'target'
 warn('');await save({...latest.current??d,[k]:p,[key]:null})
 try{const n=await call('inspect',{folder:p});if(latest.current?.[k]===p)save({...latest.current,[key]:n})}
 catch(e){warn(String(e));if(latest.current?.[k]===p)save({...latest.current,[k]:'',[key]:0})}
 }
 async function act(mode:string){
 try{warn('');await call('action',{id,mode,src:d.src||'',dst:d.dst||'',created:!!d.created});set(await call('snapshot'));latest.current=null;edit(null);show(null)}
 catch(e){warn(String(e))}
 }
 async function list(p:number){try{show(await call('errors',{export:false,offset:p*100}));go(p)}catch(e){warn(String(e))}}
 const status=s.stopping?'중지 중':s.paused?'일시정지':d.phase==='완료'&&d.errors?'완료 · 오류 있음':d.phase||'준비'
 const stats=[['성공',(d.copied||0)+(d.skipped||0),'#078466'],['중복 포함',d.skipped,'#53657e'],['오류',d.errors,'#cc4850'],['남음',(d.total||0)-done,'#203450']]
 const eta=Math.round(d.eta||0)
 return <main className="mx-auto max-w-5xl px-8 py-6">
 {title}
 <section>
 {['src','dst'].map((k,i)=> <div key={k} className="row">
 <span className="folder">{i?<FolderInput/>:<FolderOpen/>}</span>
 <div className="min-w-0 flex-1"><small>{i?'타겟 폴더':'소스 폴더'}</small><div className={'truncate font-semibold '+(!d[k]?'text-slate-400':'')} title={d[k]}>{d[k]||(i?'저장할 폴더를 선택하세요':'복사할 폴더를 선택하세요')}</div></div>
 <strong>{d[k]?(d[i?'target':'total']==null?'탐색 중':fmt(d[i?'target':'total'])+'개'):'—'}</strong>
 <button disabled={!config} onClick={()=>choose(k)}>폴더 선택</button></div>)}
 <div className="flex items-center gap-3 bg-slate-50 px-5 py-3"><CalendarDays size={17}/> 분류 기준
 <select disabled={!config} value={d.created?'1':'0'} onChange={e=>save({...d,created:e.target.value==='1'})}><option value="0">수정일</option><option value="1">생성일</option></select>
 <small className="ml-auto">저장 형식　 <b>YYYY　/　MM　/　파일명</b></small></div>
 </section>
 <section className="mt-4 p-5">
 <div className="flex items-center gap-3"><span className="badge">{status}</span><span>{fmt(done)} / {fmt(d.total||0)} 파일</span><b className="ml-auto text-2xl text-blue-600">{pct.toFixed(2)}%</b></div>
 <div className="bg-slate-100 rounded-full my-4 overflow-hidden"><div className="h-3 rounded-full bg-blue-600 transition-all" style={{width:pct+'%'}}/></div>
 <div className="grid grid-cols-4 my-5">{stats.map(([label,n,color])=><div className="stat" key={label}><small>{label}</small><div style={{color}}>{fmt(n||0)}</div></div>)}</div>
 <div className="flex items-center gap-4 border-t border-slate-100 pt-4">
 <small className="truncate flex-1" title={d.file}>{d.file||'하위 폴더 포함 · 원본 유지'}</small>
 <small>{busy&&s.rate?(s.rate/1048576).toFixed(1):'—'} MB/s　　 남은 시간　{busy&&eta?Math.floor(eta/3600)+'시간 '+Math.floor(eta%3600/60)+'분 '+eta%60+'초':'—'}</small></div>
 </section>
 <div role="status" className="mt-3 text-sm text-red-600 break-all">{notice||d.message}</div>
 <footer className="flex gap-2 mt-5">
 <button disabled={!d.errors} onClick={()=>list(0)}><AlertCircle/>오류 목록 ({fmt(d.errors||0)})</button><div className="flex-1"/>
 {busy?<><button disabled={s.stopping} onClick={()=>act('stop')}><Square/>중지</button><button className="primary" disabled={s.stopping} onClick={()=>act('pause')}>{s.paused?<Play/>:<Pause/>}{s.paused?'재개':'일시정지'}</button></>:config?<>{s.phase&&<button onClick={()=>{save(null);warn('')}}>돌아가기</button>}<button className="primary" disabled={!d.src||!d.dst||d.total==null||d.target==null} onClick={()=>act('start')}><Play/>복사 시작</button></>:<>
 <button onClick={()=>{warn('');save({src:s.src,dst:s.dst,created:s.created,total:s.total,target:s.target})}}>새 작업</button>
 {s.phase==='중지됨'?<button className="primary" onClick={()=>act('resume')}><Play/>이어서 진행</button>:s.errors>0?<button className="primary" onClick={()=>act('retry')}><RotateCw/>오류 재시도</button>:null}</>}
 </footer>
 {draft&&s.phase==='중지됨'&&<p className="text-right mt-3">복사 시작 시 이전 작업의 재개 기록이 교체됩니다.</p>}
 {rows&&<div className="fixed inset-0 bg-slate-900/35 grid place-items-center"><section className="p-6 w-11/12"><header className="flex items-center justify-between mb-4"><b>오류 목록 · {fmt(s.errors)}건</b><button onClick={()=>show(null)}><X/></button></header>
 <div className="h-[50vh] overflow-auto">{rows.map(([p,e]:string[])=><div key={p} className="break-all border-b border-slate-100 py-3">{p}<p className="text-red-600">{e}</p></div>)}</div>
 <footer className="flex gap-2 mt-4"><button onClick={()=>call('errors',{export:true,offset:0}).catch((e:any)=>alert(String(e)))}><Download/>CSV 내보내기</button><button disabled={!page} onClick={()=>list(page-1)}>이전</button><button disabled={s.errors<=100*(page+1)} onClick={()=>list(page+1)}>다음</button><button className="primary ml-auto" disabled={busy||s.phase!=='완료'} onClick={()=>act('retry')}>오류 재시도</button></footer></section></div>}
 </main>
}
createRoot(document.getElementById('root')!).render(<Workspace/>)