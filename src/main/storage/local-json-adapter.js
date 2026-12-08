const fs=require('fs'); const path=require('path'); const crypto=require('crypto');
const { preserveCorrupt, backupIfValid } = require('./safe-fs');

const SCHEMA = 2;
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const SCHEDULE_RE = /^[a-z0-9-]{3,40}$/;

class LocalJsonStorage{
 constructor(file){this.file=file;this.backup=file+'.bak';this.warning=null;this.corruptKept=null;this.recovered=false;this.warningReported=false;}
 blank(){return {schemaVersion:SCHEMA,items:[]};}
 read(){
  let text;
  try{ text=fs.readFileSync(this.file,'utf8'); }
  catch(e){
    if(e.code==='ENOENT') return this.blank();
    return this.recover('could not be read', e, false);
  }
  try{
    const d=JSON.parse(text);
    if((d.schemaVersion!==1&&d.schemaVersion!==SCHEMA)||!Array.isArray(d.items)) throw new Error('unexpected format');
    return {schemaVersion:SCHEMA,items:d.items};
  }catch(e){ return this.recover('is damaged', e, true); }
 }
 recover(what, err, heal){
  if(heal && !this.corruptKept) this.corruptKept=preserveCorrupt(this.file);
  let d=null;
  try{
    const b=JSON.parse(fs.readFileSync(this.backup,'utf8'));
    if((b.schemaVersion===1||b.schemaVersion===SCHEMA)&&Array.isArray(b.items)) d=b;
  }catch{/* no usable backup */}
  if(!this.warningReported){
    this.warningReported=true;
    this.warning=`The to-do file ${what} (${err.message}).`+
      (this.corruptKept?` A copy was kept at "${this.corruptKept}".`:'')+
      (d?' The last backup was restored.':' The list starts empty.')+
      (heal?'':' The original file was left untouched.');
  }
  const result=d?{schemaVersion:SCHEMA,items:d.items}:this.blank();
  // Only write over a genuinely damaged file; a locked/unreadable one is left alone.
  // On failure, keep recovered=true so save() cannot replace the good .bak.
  if(heal){ try{ this.persist(result); }catch{ this.recovered=true; /* keep using the in-memory copy */ } }
  return result;
 }
 takeWarning(){const w=this.warning;this.warning=null;return w;}
 persist(d){
  fs.mkdirSync(path.dirname(this.file),{recursive:true}); const tmp=this.file+'.tmp';
  fs.writeFileSync(tmp,JSON.stringify(d,null,2),{encoding:'utf8',mode:0o600}); fs.renameSync(tmp,this.file);
 }
 save(items){
  if(!Array.isArray(items)||items.length>1000) throw new Error('Invalid to-do data');
  const clean=items.map((x,i)=>{
    const item={id:/^[a-f0-9-]+$/.test(String(x.id))?x.id:crypto.randomUUID(),text:String(x.text||'').trim().slice(0,300),completed:Boolean(x.completed),dueDate:DATE_RE.test(String(x.dueDate||''))?x.dueDate:null,order:i};
    // Instances created by a recurring schedule keep their link so the
    // scheduler can dedupe and Settings can clean up removed schedules.
    if(SCHEDULE_RE.test(String(x.scheduleId||''))&&DATE_RE.test(String(x.occurrenceDate||''))){
      item.scheduleId=x.scheduleId; item.occurrenceDate=x.occurrenceDate;
    }
    return item;
  }).filter(x=>x.text);
  // After a recovery the current file is the damaged one; keep the good .bak intact.
  if(!this.recovered) backupIfValid(this.file);
  this.persist({schemaVersion:SCHEMA,updatedAt:new Date().toISOString(),items:clean}); return clean;
 }
}
module.exports={LocalJsonStorage};
