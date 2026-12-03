/**
 * Zero-dependency browser Web Worker host for `flow_engine.wasm` (`wasm32-wasip1`).
 *
 * Build the WASM module with:
 *   ./scripts/build-engine-wasi.sh ./dist
 *
 * No COOP/COEP headers or SharedArrayBuffer are required. The host page only needs
 * to serve `flow_engine.wasm` with `Content-Type: application/wasm` and spawn this
 * script as a dedicated Web Worker (`new Worker(url, { type: "module" })`).
 *
 * Protocol (postMessage):
 *   -> { id, type: "init", wasmUrl: "/path/to/flow_engine.wasm" }
 *   <- { id, ok: true }
 *
 *   -> { id, type: "run", flowJson: string, inputs?: object | string, options?: object }
 *   <- { id, ok: true, result: { ok, outputs, artifacts?, stats, trace?, error_code?, error? } }
 *
 *   -> { id, type: "inspect", flowJson: string }
 *   <- { id, ok: true, result: { ok, id, name, version, format, inputs } }
 */

let instance = null;
let memory = null;
const encoder = new TextEncoder();
const decoder = new TextDecoder();

function createWasiImports(getMemory) {
  const view = () => new DataView(getMemory().buffer);
  const u8 = () => new Uint8Array(getMemory().buffer);
  const EBADF = 8;

  return {
    wasi_snapshot_preview1: {
      random_get(buf, len) {
        // crypto.getRandomValues caps at 65536 bytes per call.
        const out = u8().subarray(buf, buf + len);
        for (let off = 0; off < out.length; off += 65536) {
          crypto.getRandomValues(out.subarray(off, Math.min(off + 65536, out.length)));
        }
        return 0;
      },
      clock_time_get(clockId, _precision, outPtr) {
        const ns =
          clockId === 0
            ? BigInt(Date.now()) * 1_000_000n
            : BigInt(Math.round(performance.now() * 1e6));
        view().setBigUint64(outPtr, ns, true);
        return 0;
      },
      environ_sizes_get(countPtr, bufSizePtr) {
        view().setUint32(countPtr, 0, true);
        view().setUint32(bufSizePtr, 0, true);
        return 0;
      },
      environ_get() {
        return 0;
      },
      fd_write(_fd, iovsPtr, iovsLen, nwrittenPtr) {
        let total = 0;
        const dv = view();
        for (let i = 0; i < iovsLen; i++) {
          total += dv.getUint32(iovsPtr + i * 8 + 4, true);
        }
        dv.setUint32(nwrittenPtr, total, true);
        return 0;
      },
      fd_close() {
        return EBADF;
      },
      fd_seek() {
        return EBADF;
      },
      fd_fdstat_get() {
        return EBADF;
      },
      fd_prestat_get() {
        return EBADF;
      },
      fd_prestat_dir_name() {
        return EBADF;
      },
      proc_exit(code) {
        throw new Error(`flow_engine WASI proc_exit(${code})`);
      },
    },
  };
}

function allocCString(str) {
  const bytes = encoder.encode(`${str}\0`);
  const ptr = instance.exports.flow_engine_alloc(bytes.length);
  if (!ptr) {
    throw new Error("flow_engine_alloc returned null");
  }
  new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
  return [ptr, bytes.length];
}

function readCString(ptr) {
  const bytes = new Uint8Array(memory.buffer);
  let end = ptr;
  while (bytes[end] !== 0) end++;
  return decoder.decode(bytes.subarray(ptr, end));
}

async function initEngine(wasmUrl) {
  let memRef = null;
  const imports = createWasiImports(() => memRef);
  const resp = await fetch(wasmUrl);
  if (!resp.ok) {
    throw new Error(`Failed to fetch ${wasmUrl}: HTTP ${resp.status}`);
  }
  const wasmBytes = await resp.arrayBuffer();
  const instantiated = await WebAssembly.instantiate(wasmBytes, imports);
  instance = instantiated.instance;
  memory = instance.exports.memory;
  memRef = memory;
}

function runFlow(flowJson, inputs, options) {
  if (!instance) {
    throw new Error("flow_engine not initialized; send { type: 'init', wasmUrl } first");
  }
  const inputsStr = typeof inputs === "string" ? inputs : JSON.stringify(inputs ?? {});
  const optsStr = typeof options === "string" ? options : JSON.stringify(options ?? {});
  const [fp, fl] = allocCString(flowJson);
  const [ip, il] = allocCString(inputsStr);
  const [op, ol] = allocCString(optsStr);
  try {
    const outPtr = instance.exports.flow_engine_run_with_options_json(fp, ip, op);
    try {
      return JSON.parse(readCString(outPtr));
    } finally {
      instance.exports.flow_engine_free_string(outPtr);
    }
  } finally {
    instance.exports.flow_engine_dealloc(fp, fl);
    instance.exports.flow_engine_dealloc(ip, il);
    instance.exports.flow_engine_dealloc(op, ol);
  }
}

function inspectInterface(flowJson) {
  if (!instance) {
    throw new Error("flow_engine not initialized; send { type: 'init', wasmUrl } first");
  }
  const [fp, fl] = allocCString(flowJson);
  try {
    const outPtr = instance.exports.flow_engine_inspect_interface_json(fp);
    try {
      return JSON.parse(readCString(outPtr));
    } finally {
      instance.exports.flow_engine_free_string(outPtr);
    }
  } finally {
    instance.exports.flow_engine_dealloc(fp, fl);
  }
}

self.onmessage = async (event) => {
  const { id, type, wasmUrl, flowJson, inputs, options } = event.data ?? {};
  try {
    if (type === "init") {
      await initEngine(wasmUrl);
      self.postMessage({ id, ok: true });
    } else if (type === "run") {
      const result = runFlow(flowJson, inputs, options);
      self.postMessage({ id, ok: true, result });
    } else if (type === "inspect") {
      const result = inspectInterface(flowJson);
      self.postMessage({ id, ok: true, result });
    } else {
      throw new Error(`Unknown worker message type: ${String(type)}`);
    }
  } catch (err) {
    self.postMessage({
      id,
      ok: false,
      error: err instanceof Error ? err.message : String(err),
    });
  }
};
