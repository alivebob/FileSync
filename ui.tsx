import React,{useState,useEffect} from 'react'
import {createRoot} from 'react-dom/client'
import {Smartphone,ArrowRightLeft,FolderOpen,FolderInput,CalendarDays,Play,Pause,Square,RotateCw,RefreshCw,ShieldCheck,Download,Check,Plus,Pencil,Trash2,ChevronRight,AlertCircle,CheckCircle2,ArrowDown,HardDrive,X} from 'lucide-react'
import './style.css'
const call=(cmd:string,data={})=>(window as any).__TAURI__.core.invoke(cmd,data)
const fmt=(n:number)=>n?.toLocaleString('ko-KR')??'—'
const mobile=(s?:string)=>!!s?.startsWith('mtp://')
const readable=(s:string)=>mobile(s)?s.split('/').slice(3).join('  /  '):s
type PhoneInfo={platform:string,protocol:string,readonly:boolean}
type PhoneItem=[string,string,PhoneInfo|null]
const phoneLabel=(p?:PhoneInfo)=>p?p.platform+' · '+p.protocol:'휴대폰'
const apple=(p?:PhoneInfo)=>p?.platform==='iPhone'||p?.platform==='iPad'
const phoneKey=(p?:string)=>p?.split('/')[2]||''
function DeviceFolders({folder,target,initial,onClose,onSelect}:{folder:string,target:boolean,initial?:PhoneInfo,onClose:()=>void,onSelect:(path:string,info?:PhoneInfo)=>void}){
 const [path,open]=useState(folder),[items,set]=useState<PhoneItem[]|null>(null),[error,warn]=useState(''),[retry,refresh]=useState(0)
 const [info,identify]=useState(initial)
 function enter(p:string,profile?:PhoneInfo|null){
   if(profile)identify(profile)
   if(!p)identify(undefined)
   set(null);warn('');open(p)
 }
 useEffect(()=>{
 let stale=false
 set(null);warn('')
 call('browse_mtp',{folder:path}).then((v:PhoneItem[])=>{if(!stale)set(target?v:v.filter(([name,,profile])=>profile||name.toLowerCase()!=='.thumbnails'))}).catch((e:any)=>{if(!stale)warn(String(e))})
 return()=>{stale=true}
 },[path,retry])
 return <div className="overlay"><section className="p-6 w-full max-w-lg" role="dialog" aria-label="휴대폰 폴더 선택">
 <header className="flex items-center justify-between"><h2 className="text-lg font-bold">{target?'타겟':'소스'} · {phoneLabel(info)}</h2><button aria-label="닫기" onClick={onClose}><X/></button></header>
 <p className="text-sm text-slate-500 my-3">{apple(info)?'잠금을 풀고 이 컴퓨터를 신뢰하세요. iCloud 사진은 기기에 원본을 다운로드하세요.':target?'쓰기 가능한 휴대폰만 선택할 수 있습니다. iPhone은 백업 소스로만 사용할 수 있습니다.':'잠금을 풀고 Android는 파일 전송, iPhone은 이 컴퓨터를 신뢰하도록 설정하세요.'}</p>
 <div className="flex gap-2 items-center">{path&&<button onClick={()=>enter(path.split('/').length>4?path.slice(0,path.lastIndexOf('/')):'')}>상위</button>}<b className="truncate flex-1" title={readable(path)}>{readable(path)||'연결된 장치'}</b><button aria-label="새로 고침" onClick={()=>refresh(retry+1)}><RefreshCw/></button></div>
 <div className="my-4 overflow-y-auto h-56 border-y border-slate-200 py-2">{error?<p className="text-red-700">{error}</p>:!items?'확인 중…':!items.length?path?(path.split('/').length===4?'저장소를 찾을 수 없습니다. 연결과 접근 권한을 확인하세요.':'하위 폴더가 없습니다.'):'연결된 휴대폰이 없습니다.':items.map(([name,p,profile])=><button className="w-full mb-1" key={p} disabled={target&&!!profile?.readonly} onClick={()=>enter(p,profile)}>{profile?<Smartphone/>:<FolderOpen/>}<span className="flex-1 truncate text-left">{name}</span>{profile&&<small>{phoneLabel(profile)}{profile.readonly?' · 소스 전용':''}</small>}<ChevronRight/></button>)}</div>
 <div className="flex justify-end gap-2"><button onClick={onClose}>취소</button><button className="primary" disabled={!items||!!error||path.split('/').length<5||(target&&!!info?.readonly)} onClick={()=>onSelect(path,info)}>이 폴더 선택</button></div>
 </section></div>
}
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
 const n=v.copied+v.skipped+v.errors+(v.missing||0)
 const label=v.stopping?'중지 중':v.paused?'일시정지':v.phase||'준비'
 return <div className={'project '+(active?'selected':'')} key={item.id}>
 <button className="open" title={item.name} onClick={()=>!active&&change('open',item.id)}>
 <FolderOpen/><div className="min-w-0 flex-1"><div className="truncate">{item.name}</div><small>{v.moving?'이동 · ':''}{label}{v.total?' · '+(100*n/v.total).toFixed(1)+'%':''}{v.errors+v.scan_errors?' · 오류 '+(v.errors+v.scan_errors):''}</small></div></button>
 <button className="remove" title={item.name+' 제거'} aria-label={item.name+' 제거'} onClick={()=>modal('remove',item)}><Trash2/></button>
 </div>})}</nav>
 <small className="flex items-center gap-2 mt-auto pt-4"><HardDrive size={16}/> 로컬 · 휴대폰 백업</small>
 </aside>
 <div className="content">
 {error&&!dialog&&<p role="alert" className="text-red-600 p-3">{error}</p>}
 {current?<Job switching={loading} key={current.id} id={current.id} s={s} set={set} initial={workspace.draft} title={<header className="flex items-center gap-3 mb-5"><h1 title={current.name} className="text-2xl font-bold truncate">{current.name}</h1><button className="icon" aria-label="이름 변경" title="이름 변경" onClick={()=>modal('rename',current)}><Pencil/></button><button className="ml-auto shrink-0" title="진행 중인 작업을 중지하고 저장합니다" onClick={()=>change('close')}><X/>프로젝트 닫기</button></header>}/>:<div className="empty"><FolderOpen size={48}/><h1 className="text-xl font-bold mt-5 mb-2">{workspace.items.length?'프로젝트를 선택하세요':'첫 프로젝트를 추가하세요'}</h1><p className="text-slate-500 mb-6">{workspace.items.length?'왼쪽 목록에서 저장된 작업을 다시 열 수 있습니다.':'프로젝트별로 폴더와 작업 상태를 저장합니다.'}</p><div>{create}</div></div>}
 </div>
 {dialog&&<div className="overlay"><form onSubmit={e=>{e.preventDefault();change(dialog.op,dialog.item?.id)}} onKeyDown={e=>{if(e.key==='Escape'){prompt(null);fail('')}}}>
 <h2 className="text-lg font-bold mb-4">{dialog.op==='remove'?'프로젝트 제거':dialog.op==='rename'?'이름 변경':'프로젝트 추가'}</h2>
 {dialog.op==='remove'?<p className="break-all"><b>‘{name}’</b> 프로젝트와 작업 기록을 제거할까요?<br/>파일은 삭제되지 않으며 이미 이동한 파일은 복원되지 않습니다.</p>:<label>프로젝트 이름<input autoFocus maxLength={60} value={name} onChange={e=>type(e.target.value)} placeholder="예: 가족 사진 백업"/></label>}
 {s.active&&(dialog.op==='create'||(dialog.op==='remove'&&dialog.item.id===current?.id))&&<p className="mt-3 text-amber-700">현재 작업이 중지됩니다.</p>}
 {error&&<p className="text-red-600 mt-3">{error}</p>}
 <div className="flex gap-2 mt-6 justify-end"><button type="button" onClick={()=>{prompt(null);fail('')}}>취소</button><button className={dialog.op==='remove'?'danger':'primary'} disabled={!name.trim()}>{dialog.op==='remove'?'제거':dialog.op==='create'?'추가':'저장'}</button></div>
 </form></div>}
 {loading&&<div className="overlay"><section className="px-6 py-4">{s.active?'작업 중지 및 저장 중…':'프로젝트 불러오는 중…'}</section></div>}
 </div>
}
const kindsList=['이미지','영상','문서','음악','압축','기타']
const examples=['JPG, PNG, HEIC, RAW 등','MP4, MOV, MKV 등','PDF, HWP, HWPX, Office, TXT 등','MP3, FLAC, M4A, WAV 등','ZIP, 7Z, RAR 등','분류되지 않은 파일과 확장자가 없는 파일']
const selectedCount=(bins:number[],mask:number)=>bins.reduce((sum,n,i)=>sum+((mask&(1<<i))?n:0),0)
function Job({id,s,set,initial,title,switching}:any){
 const [draft,edit]=useState<any>(initial),[notice,warn]=useState(''),[rows,show]=useState<any>(null),[page,go]=useState(0)
 const latest=React.useRef<any>(initial)
 const [verify,askVerify]=useState(false),[issues,showIssues]=useState(false)
 const [confirmMove,confirm]=useState('')
 const [queued,queue]=useState(false)
 const [starting,setStarting]=useState(false)
 const launching=React.useRef(false)
 function cancelQueue(){
 queue(false)
 confirm(mode=>mode==='queue'?'':mode)
 }
 function save(v:any){
 const old=latest.current
 if(!v||old?.src!==v.src||(old?.dst&&old.dst!==v.dst)||!!old?.moving!==!!v.moving||old?.kinds!==v.kinds||old?.created!==v.created)cancelQueue()
 latest.current=v;edit(v)
 return call('configure',{id,moving:!!v?.moving,kinds:v?.kinds??3,clear:!v,src:v?.src||'',dst:v?.dst||'',created:v?.created??2,total:v?.total||0,target:v?.target||0}).catch((e:any)=>warn(String(e)))
 }
 const d=draft??s, busy=s.active, config=!!draft||!s.phase, done=(d.copied||0)+(d.skipped||0)+(d.errors||0)+(d.missing||0),pct=d.total?100*done/d.total:d.phase==='완료'?100:0
 const [device,setDevice]=useState<any>(null)
 const [phones,setPhones]=useState<Record<string,PhoneInfo>>({})
 const remember=(p:string,profile:PhoneInfo)=>setPhones(old=>({...old,[phoneKey(p)]:profile}))
 useEffect(()=>{
 if(busy)return
 for(const path of [d.src,d.dst])if(mobile(path)&&!phones[phoneKey(path)])call('phone_info',{folder:path}).then((v:PhoneInfo)=>remember(path,v)).catch(()=>{})
 },[d.src,d.dst,busy])
 const mtp=mobile(d.src)||mobile(d.dst)
 const kinds=d.kinds??3
 const [bins,cache]=useState<number[]|null>(null)
 useEffect(()=>{
 if(!config||!d.src)return
 let stale=false
 cache(null)
 call('inspect',{folder:d.src,source:true}).then((b:number[])=>{
 if(stale||!latest.current)return
 cache(b)
 save({...latest.current,total:selectedCount(b,latest.current.kinds??3)})
 }).catch((e:any)=>{if(!stale&&latest.current){warn(String(e));save({...latest.current,src:'',total:0})}})
 return()=>{stale=true}
 },[config,d.src])
 function toggle(mask:number){
 if(!mask){warn('파일 종류를 한 가지 이상 선택하세요.');return}
 warn('')
 save({...d,kinds:mask,total:d.src?(bins?selectedCount(bins,mask):null):0})
 }
 const choose=async(k:string,chosen?:string,profile?:PhoneInfo)=>{
 if(k==='src'||d.dst)cancelQueue()
 let p=chosen
 try{p=p||await call('pick')}catch(e){warn(String(e));return}
 if(!p)return
 if(mobile(p)){
 try{profile=profile??await call('phone_info',{folder:p}) as PhoneInfo}catch(e){warn(String(e));return}
 remember(p,profile)
 if(k==='dst'&&profile.readonly){setDevice(null);warn(phoneLabel(profile)+' 장치는 소스 전용입니다. PC 폴더를 타겟으로 선택하세요.');return}
 if(p.split('/').length<5){setDevice({k,path:p,profile});return}
 }
 setDevice(null)
 warn(mobile(p)&&d.moving?'휴대폰을 선택해 복사 방식으로 전환했습니다.':'')
 if(mobile(p)&&d.moving)await save({...latest.current??d,moving:false})
 if(k==='src'){
 if(d.src===p&&bins){save({...latest.current??d,total:selectedCount(bins,kinds)});return}
 cache(null);save({...latest.current??d,src:p,total:null});return
 }
 await save({...latest.current??d,dst:p,target:null})
 try{const b=await call('inspect',{folder:p,source:false});if(latest.current?.dst===p)save({...latest.current,target:selectedCount(b,63)})}
 catch(e){warn(String(e));if(latest.current?.dst===p)save({...latest.current,dst:'',target:0})}
 }
 const preparing=config&&!!d.src&&(!bins||(!!d.dst&&d.target==null))
 const ready=config&&!!d.src&&!!d.dst&&!!bins&&!!d.total&&d.target!=null
 useEffect(()=>{
 if(switching||busy||!config){cancelQueue();return}
 if(!queued||preparing)return
 queue(false)
 if(ready&&latest.current===draft)void act('start',true)
 else if(!d.dst)warn('타겟 폴더를 선택한 뒤 시작하세요.')
 },[queued,preparing,ready,switching,busy,config,draft])
 function toggleQueue(){
 if(queued){queue(false);return}
 if(d.moving){confirm('queue');return}
 queue(true)
 }
 async function act(mode:string,approved=false){
 if(mode==='queue'){
 confirm('')
 if(approved&&d.moving&&d.src&&d.dst)queue(true)
 return
 }
 if(mode==='start'&&(!ready||launching.current||switching))return
 if(d.moving&&!approved&&['start','resume','retry'].includes(mode)){confirm(mode);return}
 confirm('')
 if(mode==='start'){launching.current=true;setStarting(true)}
 try{warn('');await call('action',{id,moving:!!d.moving,kinds,mode,src:d.src||'',dst:d.dst||'',created:d.created??2});set(await call('snapshot'));latest.current=null;edit(null);show(null)}
 catch(e){warn(String(e))}
 finally{if(mode==='start'){launching.current=false;setStarting(false)}}
 }
 async function list(p:number,verification=issues){try{show(await call('errors',{export:false,offset:p*100,verification}));showIssues(verification);go(p)}catch(e){warn(String(e))}}
 const reports=(s.errors||0)+(s.scan_errors||0)+(s.missing||0)
 const status=s.stopping?'중지 중':s.paused?'일시정지':d.phase==='완료'&&(d.errors||d.scan_errors)?'완료 · 오류 있음':d.phase||'준비'
 const stats=[['성공',(d.copied||0)+(d.skipped||0),'#078466'],['중복 포함',d.skipped,'#53657e'],['오류',d.errors,'#cc4850'],['남음',(d.total||0)-done,'#203450']]
 const resume=['중지됨','진행 대기'].includes(s.phase)
 const checking=busy&&['백업 검증 중','소스 탐색 중','탐색 중'].includes(s.phase)
 const eta=Math.round(d.eta||0)
 return <main className="mx-auto max-w-5xl px-8 py-6">
 {title}
 {device&&<DeviceFolders target={device.k==='dst'} initial={device.profile} folder={device.path} onClose={()=>setDevice(null)} onSelect={(p,profile)=>choose(device.k,p,profile)}/>}
 <section>
 {['src','dst'].map((k,i)=> <div key={k} className="row">
 <span className="folder">{i?<FolderInput/>:<FolderOpen/>}</span>
 <div className="min-w-0 flex-1"><small>{i?'타겟 폴더':'소스 폴더 · 백업 대상'}{mobile(d[k])&&<b className="ml-2 text-blue-600">{phoneLabel(phones[phoneKey(d[k])])}</b>}</small><div className={'truncate font-semibold '+(!d[k]?'text-slate-400':'')} title={readable(d[k])}>{readable(d[k])||(i?'저장할 폴더를 선택하세요':'복사할 폴더를 선택하세요')}</div></div>
 <strong title={i?'마지막 집계 기준 · 백업 검증 시 갱신':'선택한 종류 기준'}>{!i&&!config?fmt(d.seen??d.total)+'개':d[k]?(d[i?'target':'total']==null?'탐색 중':fmt(d[i?'target':'total'])+'개'):'—'}</strong>
 <button disabled={!config} onClick={()=>choose(k)}>폴더 선택</button>{config&&<button title="연결된 휴대폰 탐색" onClick={()=>{if(k==='src'||d.dst)cancelQueue();setDevice({k,path:''})}}><Smartphone/>휴대폰</button>}</div>)}
 <div className="filters" role="group" aria-label="백업 파일 종류">
 <span>파일 종류</span>
 {kindsList.map((label,i)=>{
 const bit=1<<i,on=!!(kinds&bit)
 return <button key={label} type="button" disabled={!config} aria-pressed={on} title={examples[i]+(bins&&config?' · '+fmt(bins[i])+'개':'')} onClick={()=>toggle(kinds^bit)}>{on&&<Check size={14}/>}{label}</button>
 })}
 {config?<button className="all" onClick={()=>toggle(kinds===63?3:63)}>{kinds===63?'기본값':'전체 선택'}</button>:null}
 </div>
 {config&&d.src&&bins&&d.total===0&&<p className="px-5 pb-2 text-amber-700">선택한 종류에 해당하는 파일이 없습니다.</p>}
 {mtp&&config&&<small className="px-5 block pb-2">{apple(phones[phoneKey(d.src)])?'Live Photo는 이미지와 영상을 모두 선택하세요. iCloud 사진은 기기에 원본이 필요합니다.':'휴대폰은 원본을 유지하는 복사만 지원합니다.'}</small>}
 <div className="flex items-center gap-3 bg-slate-50 px-5 py-3"><CalendarDays size={17}/> 분류 기준
 <select disabled={!config} value={d.created??2} onChange={e=>save({...d,created:Number(e.target.value)})}><option value="2">촬영일 우선</option><option value="0">수정일</option><option value="1">생성일</option></select>
 <label className="flex items-center gap-2">작업 방식<select title={mtp?'휴대폰은 복사만 지원합니다':''} className={d.moving?'moving':''} disabled={!config||mtp} value={d.moving?'move':'copy'} onChange={e=>save({...d,moving:e.target.value==='move'})}><option value="copy">복사</option><option disabled={mtp} value="move">이동</option></select></label>
 <small className="ml-auto">저장 형식　 <b>YYYY　/　MM　/　파일명</b></small></div>
 </section>
 <section className="mt-4 p-5 progress">
 {!config&&<div className="syncmeta">
 <span>{d.updated?<>신규 <b>{fmt(d.added)}</b>　변경·재검사 <b>{fmt(d.changed)}</b>　미처리·오류 <b>{fmt(d.carry)}</b></>:checking?'파일 확인 중':'전체 작업'}</span>
 <span>마지막 동기화　{d.synced||'—'}</span></div>}
 <div className="flex items-center gap-3"><span className="badge">{status}</span><span>{checking?(s.phase==='소스 탐색 중'?fmt(d.seen)+'개 확인 중':'확인 중'):d.updated&&d.total===0?'처리할 파일이 없습니다':(d.updated?'이번 작업　':'')+fmt(done)+' / '+fmt(d.total||0)+' 파일'}</span><b className="ml-auto text-2xl text-blue-600">{checking?'':pct.toFixed(2)+'%'}</b></div>
 <div className="bg-slate-100 rounded-full my-4 overflow-hidden"><div className="h-3 rounded-full bg-blue-600 transition-all" style={{width:pct+'%'}}/></div>
 {!!(d.missing||d.scan_errors)&&<small className="text-amber-700">원본 없음 {fmt(d.missing)}건 · 탐색 오류 {fmt(d.scan_errors)}건 {d.scan_errors>0&&" · 소스 업데이트로 다시 확인하세요"}</small>}
 <div className="grid grid-cols-4 my-5">{stats.map(([label,n,color])=><div className="stat" key={label}><small>{label}</small><div style={{color}}>{fmt(n||0)}</div></div>)}</div>
 <div className="flex items-center gap-4 border-t border-slate-100 pt-4">
 <small className="truncate flex-1" title={d.file}>{d.file||(mtp?'휴대폰 · 복사 전용 · 원본 유지':d.moving?'이동 · 같은 볼륨은 직접 이동':'하위 폴더 포함 · 원본 유지')} · 10KB 이하 제외</small>
 <small>{busy&&s.download_rate>0&&<>수신 {(s.download_rate/1048576).toFixed(1)} MiB/s　·　처리 </>}{busy&&s.rate?(d.moving?s.rate:s.rate/1048576).toFixed(1):'—'} {d.moving?'파일/초':'MiB/s'}　　 남은 시간　{busy&&eta?Math.floor(eta/3600)+'시간 '+Math.floor(eta%3600/60)+'분 '+eta%60+'초':'—'}</small></div>
 </section>
 <div role="status" className="mt-3 text-sm text-red-600 break-all">{notice||d.message}</div>
 {!config&&d.verification&&<div className="audit">{d.verification}{d.issues>0&&<button onClick={()=>list(0,true)}>이상 목록</button>}</div>}
 <footer className="actions flex flex-wrap gap-2 mt-4">
 <button disabled={!reports} onClick={()=>list(0,false)}><AlertCircle/>{s.missing?'오류·제외':'오류 목록'} ({fmt(reports)})</button><div className="flex-1"/>
 {busy?<><button disabled={s.stopping} onClick={()=>act('stop')}><Square/>중지</button><button className="primary" disabled={s.stopping} onClick={()=>act('pause')}>{s.paused?<Play/>:<Pause/>}{s.paused?'재개':'일시정지'}</button></>:config?<>{s.phase&&<button onClick={()=>{save(null);warn('')}}>돌아가기</button>}{preparing||queued?<button className={queued?'primary':''} aria-pressed={queued} disabled={switching||starting||(!!d.moving&&!d.dst)} title={queued?'클릭하면 자동 시작을 취소합니다':d.moving&&!d.dst?'타겟 폴더를 먼저 선택하세요':'클릭하면 준비가 끝나는 즉시 자동으로 시작합니다'} onClick={toggleQueue}>{queued?<Check/>:<Play/>}{queued?'자동 시작':'준비 중…'}</button>:<button className="primary" disabled={!ready||starting||switching} onClick={()=>act('start')}><Play/>{d.moving?'이동':'복사'} 시작</button>}</>:<>
 <button onClick={()=>askVerify(true)}><ShieldCheck/>백업 검증</button>
 <button onClick={()=>{warn('');save({kinds,moving:!!s.moving,src:s.src,dst:s.dst,created:s.created??2,total:s.seen??s.total,target:s.target})}}>새 작업</button>
 <button className={resume?'':'primary'} onClick={()=>act('update')} title="소스를 비교하고 처리 목록만 갱신합니다"><RefreshCw/>소스 업데이트</button>
 {resume?<button className="primary" onClick={()=>act('resume')}><Play/>이어서 진행</button>:s.errors>0?<button className="primary" onClick={()=>act('retry')}><RotateCw/>오류 재시도</button>:null}</>}
 </footer>
 {draft&&resume&&<p className="text-right mt-3">작업 시작 시 이전 작업의 재개 기록이 교체됩니다.</p>}
 {verify&&<div className="overlay"><section className="p-6 max-w-lg"><h2 className="font-bold text-lg">백업 검증</h2><p className="my-4">작업 이력에 기록된 타겟 파일의 경로와 크기를 검사합니다. 내용 검증은 PC 백업본을 저장할 때 기록한 해시와 비교합니다. 휴대폰을 분리해도 검사할 수 있습니다. 기존 백업에 해시와 비교할 원본이 없으면 크기만 검사합니다. 대용량 파일은 시간이 걸릴 수 있습니다.</p><p>검증은 파일을 변경하지 않습니다. 소스 업데이트로 남아 있는 원본을 다시 백업할 수 있습니다. 원본을 삭제하기 전에 오류·원본 없음·크기만 검사한 항목을 확인하세요.</p><div className="flex justify-end gap-2 mt-5"><button onClick={()=>askVerify(false)}>취소</button><button onClick={()=>{askVerify(false);act('deep')}}>내용 검증</button><button className="primary" onClick={()=>{askVerify(false);act('verify')}}>빠른 검증</button></div></section></div>}
 {confirmMove&&<div className="overlay" role="alertdialog" aria-modal="true" aria-labelledby="move-heading" onKeyDown={e=>{if(e.key==='Escape')confirm('')}}>
 <section className="p-6 max-w-lg break-all"><h2 id="move-heading" className="text-xl font-bold mb-4">{confirmMove==='queue'?'준비가 끝나면 자동으로 이동할까요?':'파일을 이동할까요?'}</h2>
 <p className="mb-2">소스　{d.src}</p><p className="mb-4">타겟　{d.dst}</p>
 <p className="text-red-700 font-semibold">파일을 타겟으로 이동하면 소스에 남지 않습니다. 동일한 중복 파일은 내용 검증 후 원본을 영구 삭제합니다.</p>
 <p className="mt-2">중지해도 이미 이동한 파일은 되돌아오지 않습니다.</p>
 <div className="flex justify-end gap-2 mt-6"><button autoFocus onClick={()=>confirm('')}>취소</button><button className="danger" onClick={()=>act(confirmMove,true)}>{confirmMove==='queue'?'자동 이동 예약':'확인 후 이동'}</button></div></section></div>}
 {rows&&<div className="fixed inset-0 bg-slate-900/35 grid place-items-center"><section className="p-6 w-11/12"><header className="flex items-center justify-between mb-4"><b>{issues?'검증 이상':'오류 및 원본 없음'} · {fmt(issues?s.issues:reports)}건</b><button onClick={()=>show(null)}><X/></button></header>
 <div className="h-[50vh] overflow-auto">{rows.map(([p,e]:string[],i:number)=><div key={i} className="break-all border-b border-slate-100 py-3">{p}<p className="text-red-600">{e}</p></div>)}</div>
 <footer className="flex gap-2 mt-4"><button onClick={()=>call('errors',{export:true,offset:0,verification:issues}).catch((e:any)=>alert(String(e)))}><Download/>CSV 내보내기</button><button disabled={!page} onClick={()=>list(page-1)}>이전</button><button disabled={(issues?s.issues:reports)<=100*(page+1)} onClick={()=>list(page+1)}>다음</button><button className="primary ml-auto" disabled={issues||!s.errors||busy||s.phase!=='완료'} onClick={()=>act('retry')}>오류 재시도</button></footer></section></div>}
 </main>
}
createRoot(document.getElementById('root')!).render(<Workspace/>)