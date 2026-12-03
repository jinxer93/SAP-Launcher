const fs=require('fs'); const path=require('path'); const crypto=require('crypto');
class LocalJsonStorage{
 constructor(file){this.file=file;this.backup=file+'.bak';}
 blank(){return {schemaVersion:1,items:[]};}
 read(){
  try{if(!fs.existsSync(this.file)) return this.blank(); const d=JSON.parse(fs.readFileSync(this.file,'utf8')); if(d.schemaVersion!==1||!Array.isArray(d.items)) throw new Error(); return d;}
  catch{try{return JSON.parse(fs.readFileSync(this.backup,'utf8'));}catch{return this.blank();}}
 }
 save(items){
  if(!Array.isArray(items)||items.length>1000) throw new Error('Invalid to-do data');
  const clean=items.map((x,i)=>({id:/^[a-f0-9-]+$/.test(String(x.id))?x.id:crypto.randomUUID(),text:String(x.text||'').trim().slice(0,300),completed:Boolean(x.completed),dueDate:/^\d{4}-\d{2}-\d{2}$/.test(String(x.dueDate||''))?x.dueDate:null,order:i})).filter(x=>x.text);
  fs.mkdirSync(path.dirname(this.file),{recursive:true}); const tmp=this.file+'.tmp'; const data=JSON.stringify({schemaVersion:1,updatedAt:new Date().toISOString(),items:clean},null,2);
  fs.writeFileSync(tmp,data,{encoding:'utf8',mode:0o600}); if(fs.existsSync(this.file)) fs.copyFileSync(this.file,this.backup); fs.renameSync(tmp,this.file); return clean;
 }
}
module.exports={LocalJsonStorage};
