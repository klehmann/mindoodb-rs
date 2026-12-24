// Runs the probe in a dedicated worker and posts one result object.
import init, { use_opfs, WebSession } from "/pkg/mindoodb_wasm.js";
onmessage = async ({ data: { fixture, dir, title } }) => {
  try {
    const wasm = await init(), out = {}, time = async (k, f) => { const t = performance.now(); const r = await f(); out[k + "Ms"] = Math.round(performance.now() - t); return r; };
    await time("opfs", () => use_opfs(dir));
    const s = new WebSession(JSON.stringify({ ...fixture, serverUrl: location.origin }), "main.db");
    out.docsAtStart = s.doc_ids("", 1e6).length;
    out.firstSync = [...await time("firstSync", () => s.sync())];
    const ids = s.doc_ids("", 1e6);
    out.docs = ids.length;
    out.readable = await time("readAll", () => ids.filter((id) => JSON.parse(s.doc_json(id)) !== null).length);
    out.samplesEqual = fixture.samples.filter(({ id, data }) => {
      const got = JSON.parse(s.doc_json(id));
      return ["counter", "body", "status"].every((k) => got[k] === data[k]);
    }).length;
    if (title) { out.created = s.create_doc(title); s.set_title(out.created, title + " (edited)"); out.secondSync = [...s.sync()]; }
    out.wasmMemoryMb = +(wasm.memory.buffer.byteLength / 2 ** 20).toFixed(1);
    s.free(); postMessage(out);
  } catch (e) { postMessage({ error: String(e?.stack ?? e) }); }
};
