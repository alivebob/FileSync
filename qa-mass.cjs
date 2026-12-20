const fs=require('fs'), crypto=require('crypto'), assert=require('assert/strict')
const mode=process.argv[2], root='qa-mass01'
if(mode==='make')fs.mkdirSync(root)
process.chdir(root)
const sum=b=>crypto.createHash('sha256').update(b).digest('hex')
const manifest={},expected={},seed={}
function item(path,b,t){
 if(mode==='make'){fs.mkdirSync(require('path').dirname(path),{recursive:true});fs.writeFileSync(path,b,{flag:'wx'});fs.utimesSync(path,t,t)}
 return [sum(b),t.getTime()]
}
for(let i=0;i<10000;i++){
 const t=new Date(2021+i%5,i%12,15,12,30),dir='out/'+t.getFullYear()+'/'+('0'+(i%12+1)).slice(-2)+'/',name='테스트_'+i+'.jpg'
 const b=Buffer.alloc(i%100===99?0:32768,String(i)+'-orig')
 const rec=item('in/A/'+i%50+'/'+name,b,t)
 manifest['in/A/'+i%50+'/'+name]=rec
 expected[dir+name]=[rec]
 if(i<2000){
 const p='in/B/'+i%50+'/'+name
 const other=i<1000?b:Buffer.alloc(b.length||1,String(i)+'-diff')
 manifest[p]=item(p,other,t)
 if(i>=1000)expected[dir+name].push(manifest[p])
 }
 if(i<500)seed[dir+name]=item(dir+name,b,t)
}
const list=d=>fs.readdirSync(d,{recursive:true,withFileTypes:true}).filter(e=>e.isFile()).map(e=>require('path').relative('.',require('path').join(e.parentPath,e.name)).replaceAll('\\','/'))
const record=p=>[sum(fs.readFileSync(p)),Math.round(fs.statSync(p).mtimeMs)]
if(mode==='make'){console.log(list('in').length,list('out').length);process.exit()}
const paths=list('out'), ids=Object.fromEntries(paths.map(p=>{const st=fs.statSync(p,{bigint:true});return [p,String(st.ino)+'-'+st.birthtimeNs]}))
if(mode==='checkpoint'){fs.writeFileSync('checkpoint.json',JSON.stringify(ids));console.log(paths.length);process.exit()}
for(const [p,id] of Object.entries(JSON.parse(fs.readFileSync('checkpoint.json'))))assert.equal(ids[p],id,p)
assert.equal(list('in').length,12000)
for(const [p,r] of Object.entries(manifest))assert.deepEqual(record(p),r,p)
for(const [p,r] of Object.entries(seed))assert.deepEqual(record(p),r,p)
assert.equal(paths.length,11000)
for(const [p,recs] of Object.entries(expected)){
 const actual=[record(p)]
 if(recs.length===2)actual.push(record(p.replace('.jpg',' (1).jpg')))
 assert.deepEqual(actual.sort(),recs.sort(),p)
}
console.log('PASS: 12000 sources, 11000 outputs, SHA256, mtime, 500 seeds, checkpoint identities, 1000 numbered collisions, 60 months')