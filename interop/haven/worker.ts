import { IndexedDBContentAddressedStoreFactory } from "MDB/src/browser/appendonlystores/IndexedDBContentAddressedStoreFactory";
import { SqliteContentAddressedStoreFactory, createSqlBackend, createWasmSqliteExecutor } from "MDB/src/sqlite/index";
import { MigratingContentAddressedStoreFactory } from "MDB/src/core/appendonlystores/migration/StoreMigration";
// @ts-ignore
import init from "/sqlite3.mjs";
const hex=(b:ArrayBuffer)=>[...new Uint8Array(b)].map(x=>x.toString(16).padStart(2,"0")).join("");
onmessage = async () => { try {
  const s:any = await init({ locateFile:()=>"/sqlite3.wasm" });
  const pool = await s.installOpfsSAHPoolVfs({ name:"haven-pool", directory:"/haven-try", initialCapacity:16 });
  if (s.capi.sqlite3mc_vfs_create(pool.vfsName,0)) throw Error("vfs");
  const dbs:any[]=[];
  const open=(n:string)=>{ const db=new s.oo1.DB({filename:n,vfs:"multipleciphers-"+pool.vfsName,flags:"c"});
    db.exec("PRAGMA cipher = 'sqlcipher'; PRAGMA legacy = 4; PRAGMA key = \"x'"+"ab".repeat(32)+"'\";");
    db.exec("PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = DELETE; PRAGMA synchronous = NORMAL;"); dbs.push(db); return db; };
  const idb = new IndexedDBContentAddressedStoreFactory("tenant-try-u-1");
  const old = idb.createStore("main").docStore;
  const all=[]; for (let i=0;i<30;i++){ const data=new Uint8Array(i%10?40:100000).fill(i+1);
    all.push({entryType:"doc_change",id:"d_d_"+i,docId:"d",dependencyIds:i?["d_d_"+(i-1)]:[],createdAt:i,createdByPublicKey:"k",contentHash:hex(await crypto.subtle.digest("SHA-256",data)),decryptionKeyId:"default",signature:new Uint8Array([1,2,3]),originalSize:1,encryptedSize:data.length,encryptedData:data}); }
  await old.putEntries(all as any);
  const target = new SqliteContentAddressedStoreFactory((db:string,k:any)=>createSqlBackend(createWasmSqliteExecutor(open("/haven-"+db+"-"+k+".db"))));
  const now = new MigratingContentAddressedStoreFactory(target as any, idb).createStore("main").docStore;
  const ids = await now.getAllIds();
  dbs.forEach(d=>d.close());
  const name = pool.getFileNames().find((n:string)=>/main-doc/.test(n));
  postMessage({ n:ids.length, names:pool.getFileNames(), bytes:await pool.exportFile(name) });
} catch(e:any){ postMessage({error:String(e?.stack??e)}); } };
