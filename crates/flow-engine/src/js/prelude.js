// Flow Engine JS Prelude — evaluated once per QuickJS-NG Context.
// Exposes all Nucleation + Flow scripting classes and standard helpers with zero ambient I/O.

function __normalizeBlock(name) {
  const s = String(name ?? "stone").trim();
  if (!s) return "minecraft:stone";
  const b = s.indexOf("[");
  const c = s.indexOf("{");
  let cut = s.length;
  if (b >= 0 && b < cut) cut = b;
  if (c >= 0 && c < cut) cut = c;
  const head = s.slice(0, cut);
  return head.includes(":") ? s : "minecraft:" + s;
}

class Build {
  constructor(id) { this.__handleId = id; this.__handleKind = "build"; this.id = id; }
  static create(name = "build") { return new Build(__nuc.buildCreate(String(name ?? "build"))); }
  static fromBytes(data, format) {
    if (data instanceof Build) return data;
    const raw = (data && typeof data === "object" && !(data instanceof Uint8Array))
      ? (data.data !== undefined ? data.data : data.base64)
      : data;
    const fmt = format !== undefined ? format : (data && typeof data === "object" ? data.format : undefined);
    return new Build(__flow.decodeSchematic(raw, fmt === undefined ? "" : String(fmt)));
  }
  static comparatorSignal(slots, items = []) {
    return __flow.buildComparatorSignal(Number(slots) | 0, JSON.stringify(items ?? []));
  }
  set(x, y, z, block) { __nuc.buildSet(this.id, x | 0, y | 0, z | 0, String(block)); return this; }
  get(x, y, z) { return __nuc.buildGet(this.id, x | 0, y | 0, z | 0); }
  box(x1, y1, z1, x2, y2, z2, block) { __nuc.buildBox(this.id, x1 | 0, y1 | 0, z1 | 0, x2 | 0, y2 | 0, z2 | 0, String(block)); return this; }
  hollowBox(x1, y1, z1, x2, y2, z2, block) { __nuc.buildHollowBox(this.id, x1 | 0, y1 | 0, z1 | 0, x2 | 0, y2 | 0, z2 | 0, String(block)); return this; }
  walls(x1, y1, z1, x2, y2, z2, block) { __nuc.buildWalls(this.id, x1 | 0, y1 | 0, z1 | 0, x2 | 0, y2 | 0, z2 | 0, String(block)); return this; }
  sphere(cx, cy, cz, r, block) { __nuc.buildSphere(this.id, Number(cx), Number(cy), Number(cz), Number(r), String(block)); return this; }
  line(x1, y1, z1, x2, y2, z2, block) { __nuc.buildLine(this.id, x1 | 0, y1 | 0, z1 | 0, x2 | 0, y2 | 0, z2 | 0, String(block)); return this; }
  paste(other, dx = 0, dy = 0, dz = 0, opts = {}) {
    const oid = other instanceof Build ? other.id : String(other);
    __nuc.buildPaste(this.id, oid, dx | 0, dy | 0, dz | 0, opts && opts.skipAir === false ? false : true);
    return this;
  }
  fillExpr(bounds, expr, palette) {
    return __nuc.buildFillExpr(this.id, bounds, String(expr), palette || []);
  }
  setBlocks(positions, block) {
    __flow.buildSetBlocks(this.id, positions || [], String(block));
    return this;
  }
  setBlockEntity(x, y, z, id, snbt = "{}") {
    __flow.buildSetBlockEntity(this.id, x | 0, y | 0, z | 0, String(id), String(snbt));
    return this;
  }
  setBarrelSignal(x, y, z, signal, facing = "up") {
    __flow.buildSetBarrelSignal(this.id, x | 0, y | 0, z | 0, Number(signal), String(facing));
    return this;
  }
  setContainer(x, y, z, block, items = [], opts = {}) {
    __flow.buildSetContainer(this.id, x | 0, y | 0, z | 0, JSON.stringify({ block: String(block), items: items ?? [], opts: opts ?? {} }));
    return this;
  }
  setChest(x, y, z, items = [], opts = {}) {
    const o = opts || {};
    const kind = o.trapped ? "minecraft:trapped_chest" : "minecraft:chest";
    const facing = o.facing || "north";
    const type = o.type || "single";
    return this.setContainer(x, y, z, `${kind}[facing=${facing},type=${type}]`, items, o);
  }
  setBarrel(x, y, z, items = [], opts = {}) {
    const o = opts || {};
    const facing = o.facing || "up";
    return this.setContainer(x, y, z, `minecraft:barrel[facing=${facing},open=false]`, items, o);
  }
  setHopper(x, y, z, items = [], opts = {}) {
    const o = opts || {};
    const facing = o.facing || "down";
    return this.setContainer(x, y, z, `minecraft:hopper[facing=${facing},enabled=true]`, items, o);
  }
  setShulker(x, y, z, items = [], opts = {}) {
    const o = opts || {};
    const color = o.color ? `${String(o.color).toLowerCase()}_shulker_box` : "shulker_box";
    const facing = o.facing || "up";
    return this.setContainer(x, y, z, `minecraft:${color}[facing=${facing}]`, items, o);
  }
  setDispenser(x, y, z, items = [], opts = {}) {
    const o = opts || {};
    const kind = o.dropper ? "minecraft:dropper" : "minecraft:dispenser";
    const facing = o.facing || "north";
    return this.setContainer(x, y, z, `${kind}[facing=${facing},triggered=false]`, items, o);
  }
  setDropper(x, y, z, items = [], opts = {}) {
    return this.setDispenser(x, y, z, items, { ...(opts || {}), dropper: true });
  }
  setFurnace(x, y, z, opts = {}) {
    const o = opts || {};
    const kind = (o.kind === "blast_furnace" || o.kind === "smoker") ? o.kind : "furnace";
    const facing = o.facing || "north";
    const slots = {};
    if (o.input != null) slots[0] = o.input;
    if (o.fuel != null) slots[1] = o.fuel;
    if (o.output != null) slots[2] = o.output;
    const items = Array.isArray(o.items) ? o.items : slots;
    return this.setContainer(x, y, z, `minecraft:${kind}[facing=${facing},lit=false]`, items, o);
  }
  setBrewingStand(x, y, z, opts = {}) {
    const o = opts || {};
    const slots = {};
    if (Array.isArray(o.bottles)) {
      for (let i = 0; i < Math.min(3, o.bottles.length); i++) {
        if (o.bottles[i] != null) slots[i] = o.bottles[i];
      }
    }
    if (o.ingredient != null) slots[3] = o.ingredient;
    if (o.fuel != null) slots[4] = o.fuel;
    const items = Array.isArray(o.items) ? o.items : slots;
    const b0 = slots[0] != null, b1 = slots[1] != null, b2 = slots[2] != null;
    return this.setContainer(x, y, z, `minecraft:brewing_stand[has_bottle_0=${b0},has_bottle_1=${b1},has_bottle_2=${b2}]`, items, o);
  }
  setContainerSignal(x, y, z, block, signal, opts = {}) {
    return this.setContainer(x, y, z, block, [], { ...(opts || {}), signal: Number(signal) });
  }
  setJukebox(x, y, z, disc = "") {
    __flow.buildSetJukebox(this.id, x | 0, y | 0, z | 0, String(disc ?? ""));
    return this;
  }
  setLectern(x, y, z, pages = [], opts = {}) {
    __flow.buildSetLectern(this.id, x | 0, y | 0, z | 0, JSON.stringify(pages ?? []), JSON.stringify(opts ?? {}));
    return this;
  }
  setSign(x, y, z, lines = [], opts = {}) {
    __flow.buildSetSign(this.id, x | 0, y | 0, z | 0, JSON.stringify(lines ?? []), JSON.stringify(opts ?? {}));
    return this;
  }
  setItemFrame(x, y, z, item = "", opts = {}) {
    __flow.buildSetItemFrame(this.id, x | 0, y | 0, z | 0, String(item ?? ""), JSON.stringify(opts ?? {}));
    return this;
  }
  getContainer(x, y, z) {
    return JSON.parse(__flow.buildGetContainer(this.id, x | 0, y | 0, z | 0));
  }
  getBlockEntity(x, y, z) {
    return JSON.parse(__flow.buildGetBlockEntity(this.id, x | 0, y | 0, z | 0));
  }
  itemCounts() {
    return JSON.parse(__flow.buildItemCounts(this.id));
  }
  replace(mapping) { return __nuc.buildReplace(this.id, JSON.stringify(mapping || {})); }
  counts(includeAirOrOpts = false) {
    let includeAir = false;
    let facts = false;
    if (includeAirOrOpts && typeof includeAirOrOpts === "object") {
      includeAir = Boolean(includeAirOrOpts.includeAir ?? includeAirOrOpts.include_air ?? false);
      facts = Boolean(includeAirOrOpts.facts ?? false);
    } else {
      includeAir = Boolean(includeAirOrOpts);
    }
    return JSON.parse(__nuc.buildCounts(this.id, includeAir, facts));
  }
  blockCount() { return __nuc.buildBlockCount(this.id); }
  rotateX(deg = 90) { __flow.buildRotate(this.id, "x", Number(deg) | 0); return this; }
  rotateY(deg = 90) { __flow.buildRotate(this.id, "y", Number(deg) | 0); return this; }
  rotateZ(deg = 90) { __flow.buildRotate(this.id, "z", Number(deg) | 0); return this; }
  flipX() { __nuc.buildFlipX(this.id); return this; }
  flipZ() { __nuc.buildFlipZ(this.id); return this; }
  translate(dx, dy, dz) { __nuc.buildTranslate(this.id, dx | 0, dy | 0, dz | 0); return this; }
  bounds() { return JSON.parse(__flow.buildBounds(this.id)); }
  normalize() { __flow.buildNormalize(this.id); return this; }
  simulationOrigin() { return JSON.parse(__flow.buildSimulationOrigin(this.id)); }
  preview(label = "Build") { return { schemId: this.id, label: String(label), blocks: this.blockCount() }; }
}

class Grid {
  constructor(id) {
    this.__handleId = id;
    this.__handleKind = "grid";
    this.id = id;
    this._buf = null;
    this._w = undefined;
    this._h = undefined;
    this._dirty = false;
  }
  static create(width, height, fill = 0) {
    return new Grid(__nuc.gridCreate(Number(width) | 0, Number(height) | 0, Number(fill)));
  }
  static fromField(field, width, height, opts = {}) {
    const fid = field instanceof Field ? field.id : String(field);
    return new Grid(__nuc.gridFromField(fid, Number(width) | 0, Number(height) | 0, JSON.stringify(opts || {})));
  }
  static fromArray(width, height, values) {
    const f32 = values instanceof Float32Array ? values : Float32Array.from(values || []);
    return new Grid(__flow.gridFromArray(Number(width) | 0, Number(height) | 0, f32));
  }
  __ensureBuf() {
    if (!this._buf) {
      this._w = __nuc.gridWidth(this.id);
      this._h = __nuc.gridHeight(this.id);
      this._buf = __flow.gridReadBuf(this.id);
      this._dirty = false;
    }
    return this._buf;
  }
  __flush() {
    if (this._dirty && this._buf) {
      __flow.gridWriteBuf(this.id, this._w | 0, this._h | 0, this._buf);
      this._dirty = false;
    }
    return this;
  }
  get width() { return this._w !== undefined ? this._w : (this._w = __nuc.gridWidth(this.id)); }
  get height() { return this._h !== undefined ? this._h : (this._h = __nuc.gridHeight(this.id)); }
  get(x, z) {
    const buf = this.__ensureBuf();
    const ix = x | 0, iz = z | 0;
    if (ix < 0 || iz < 0 || ix >= this._w || iz >= this._h) return 0;
    return buf[iz * this._w + ix];
  }
  set(x, z, value) {
    const buf = this.__ensureBuf();
    const ix = x | 0, iz = z | 0;
    if (ix >= 0 && iz >= 0 && ix < this._w && iz < this._h) {
      buf[iz * this._w + ix] = +value;
      this._dirty = true;
    }
    return this;
  }
  toArray() {
    this.__flush();
    return __flow.gridReadBuf(this.id);
  }
  normalize() { this.__flush(); return new Grid(__nuc.gridNormalize(this.id)); }
  clamp(lo, hi) { this.__flush(); return new Grid(__nuc.gridClamp(this.id, Number(lo), Number(hi))); }
  scaleOffset(mul, add = 0) { this.__flush(); return new Grid(__nuc.gridScaleOffset(this.id, Number(mul), Number(add))); }
  terrace(steps) { this.__flush(); return new Grid(__nuc.gridTerrace(this.id, Number(steps) | 0)); }
  blur(radius = 1) { this.__flush(); return new Grid(__nuc.gridBlur(this.id, Number(radius) | 0)); }
  erode(iterations = 16, talus = 0.04, rate = 0.25) {
    this.__flush();
    return new Grid(__nuc.gridErode(this.id, Number(iterations) | 0, Number(talus), Number(rate)));
  }
  add(other) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "add", 0.5)); }
  sub(other) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "sub", 0.5)); }
  mul(other) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "mul", 0.5)); }
  min(other) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "min", 0.5)); }
  max(other) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "max", 0.5)); }
  lerp(other, t = 0.5) { this.__flush(); if (other && other.__flush) other.__flush(); return new Grid(__nuc.gridCombine(this.id, other.id, "lerp", Number(t))); }
  toHeightmap(opts = {}) { this.__flush(); return new Build(__nuc.gridToHeightmap(this.id, JSON.stringify(opts || {}))); }
  toBiomes(moisture, opts = {}) {
    this.__flush();
    if (moisture && moisture.__flush) moisture.__flush();
    const mid = moisture instanceof Grid ? moisture.id : String(moisture);
    return new Build(__nuc.gridToBiomes(this.id, mid, JSON.stringify(opts || {})));
  }
}

class Field {
  constructor(id) { this.__handleId = id; this.__handleKind = "field"; this.id = id; }
  static sphere(r) { return new Field(__nuc.fieldSphere(Number(r))); }
  static box(hx, hy, hz, round = 0) { return new Field(__nuc.fieldBox(Number(hx), Number(hy), Number(hz), Number(round))); }
  static ellipsoid(rx, ry, rz) { return new Field(__nuc.fieldEllipsoid(Number(rx), Number(ry), Number(rz))); }
  static cylinder(r, halfH) { return new Field(__nuc.fieldCylinder(Number(r), Number(halfH))); }
  static torus(majorR, minorR) { return new Field(__nuc.fieldTorus(Number(majorR), Number(minorR))); }
  static perlin2(freq = 0.05, seed = 42, octaves = 4) { return new Field(__nuc.fieldPerlin2(Number(freq), Number(seed) | 0, Number(octaves) | 0)); }
  static perlin3(freq = 0.08, seed = 42, octaves = 4) { return new Field(__nuc.fieldPerlin3(Number(freq), Number(seed) | 0, Number(octaves) | 0)); }
  static expr(source, bounds) { return new Field(__nuc.fieldExpr(String(source), bounds ? JSON.stringify(bounds) : "")); }
  translate(dx, dy, dz) { return new Field(__nuc.fieldTranslate(this.id, Number(dx), Number(dy), Number(dz))); }
  rotate(rx, ry, rz) { return new Field(__nuc.fieldRotate(this.id, Number(rx), Number(ry), Number(rz))); }
  scale(s) { return new Field(__nuc.fieldScale(this.id, Number(s))); }
  shell(thickness) { return new Field(__nuc.fieldShell(this.id, Number(thickness))); }
  addConst(v) { return new Field(__nuc.fieldAddConst(this.id, Number(v))); }
  displace(noise, amp = 1.0) { return new Field(__nuc.fieldDisplace(this.id, noise.id, Number(amp))); }
  union(other) { return new Field(__nuc.fieldUnion(this.id, other.id)); }
  smoothUnion(other, k = 2.0) { return new Field(__nuc.fieldSmoothUnion(this.id, other.id, Number(k))); }
  subtract(other) { return new Field(__nuc.fieldSubtract(this.id, other.id)); }
  intersect(other) { return new Field(__nuc.fieldIntersect(this.id, other.id)); }
  tag(id) { return new Field(__nuc.fieldTag(this.id, Number(id) | 0)); }
  voxelize(material, opts = {}) {
    const mid = material instanceof Material ? material.id : __nuc.matSolid(String(material || "stone"));
    return new Build(__nuc.voxelize(this.id, mid, JSON.stringify(opts || {})));
  }
}

class Material {
  constructor(id) { this.__handleId = id; this.__handleKind = "material"; this.id = id; }
  static solid(block) { return new Material(__nuc.matSolid(String(block))); }
  static weighted(blocks, weights, seed = 17) {
    return new Material(__nuc.matWeighted(JSON.stringify(blocks || []), JSON.stringify(weights || []), Number(seed) | 0));
  }
  static oklabGradient(colorA, colorB, opts = {}) {
    return new Material(__nuc.matOklabGradient(String(colorA), String(colorB), JSON.stringify(opts || {})));
  }
  static islandTerrain() { return new Material(__nuc.matIslandTerrain()); }
  static byTag(cases, blendSeam = true) {
    const mapped = {};
    for (const k of Object.keys(cases || {})) {
      mapped[k] = cases[k] instanceof Material ? cases[k].id : __nuc.matSolid(String(cases[k]));
    }
    return new Material(__nuc.matTagMatcher(JSON.stringify(mapped), Boolean(blendSeam)));
  }
}

class Palette {
  constructor(id) { this.__handleId = id; this.__handleKind = "palette"; this.id = id; }
  static all() { return new Palette(__nuc.palPreset("all")); }
  static solid() { return new Palette(__nuc.palPreset("solid")); }
  static concrete() { return new Palette(__nuc.palPreset("concrete")); }
  static wool() { return new Palette(__nuc.palPreset("wool")); }
  static terracotta() { return new Palette(__nuc.palPreset("terracotta")); }
  static wood() { return new Palette(__nuc.palPreset("wood")); }
  static grayscale() { return new Palette(__nuc.palPreset("grayscale")); }
  static fromBlocks(blocks) { return new Palette(__nuc.palFromBlocks(JSON.stringify(blocks || []))); }
  static gradient(from, to, steps = 5, family = "solid") {
    const pal = new Palette(__nuc.palPreset(String(family || "solid")));
    return pal.gradient(from, to, steps);
  }
  forMaterial(transparent = false) { return new Palette(__flow.palForMaterial(this.id, Boolean(transparent))); }
  len() { return __flow.palLen(this.id); }
  blocks() { return __flow.palBlocks(this.id); }
  ids() { return __flow.palBlocks(this.id); }
  sorted(by = "lightness") { return __flow.palSorted(this.id, String(by || "lightness")); }
  gradient(from, to, steps = 5) { return __flow.palGradient(this.id, String(from || ""), String(to || ""), Number(steps) | 0); }
  closest(r, g, b) { return __nuc.palClosest(this.id, r | 0, g | 0, b | 0); }
  closestBlock(r, g, b) { return this.closest(r, g, b); }
  imageToSchematic(rgba, width, height, opts = {}) {
    const bytes = rgba instanceof Uint8Array ? rgba : Uint8Array.from(rgba || []);
    return new Build(__nuc.palImageToSchematic(this.id, bytes, Number(width) | 0, Number(height) | 0, JSON.stringify(opts || {})));
  }
}

class SimWatcher {
  constructor(simId, watchId) {
    this._simId = simId;
    this._watchId = watchId;
  }
  samples() { return JSON.parse(__flow.simWatchSamples(this._simId, this._watchId)); }
  current() { return JSON.parse(__flow.simWatchCurrent(this._simId, this._watchId)); }
  bounds() { return JSON.parse(__flow.simWatchBounds(this._simId, this._watchId)); }
  reset() { __flow.simWatchReset(this._simId, this._watchId); return this; }
  stop() { __flow.simWatchStop(this._simId, this._watchId); return this; }
}

class Sim {
  constructor(id) { this.__handleId = id; this.__handleKind = "sim"; this.id = id; }
  static from(build, optsOrSettle) {
    const bid = build instanceof Build ? build.id : String(build);
    let spec = "placement";
    if (typeof optsOrSettle === "string") {
      spec = optsOrSettle;
    } else if (optsOrSettle && typeof optsOrSettle === "object") {
      spec = JSON.stringify(optsOrSettle);
    }
    return new Sim(__nuc.simCreate(bid, spec));
  }
  static blockEntityAudit(build) {
    const bid = build instanceof Build ? build.id : String(build);
    return JSON.parse(__flow.simBlockEntityAudit(bid));
  }
  origin() { return JSON.parse(__flow.simOrigin(this.id)); }
  hasKnownOrigin() { return Boolean(__flow.simHasKnownOrigin(this.id)); }
  settleMode() { return __flow.simSettleMode(this.id); }
  motionSemantics() { return __flow.simMotionSemantics(this.id); }
  bounds() { return JSON.parse(__flow.simBounds(this.id)); }
  seed(seed) { __flow.simSeed(this.id, Number(seed)); return this; }
  discardRecording() { __flow.simDiscardRecording(this.id); return this; }
  refusal() { return JSON.parse(__flow.simRefusal(this.id)); }
  quiescent() { return Boolean(__flow.simQuiescent(this.id)); }
  use(x, y, z) { __nuc.simUse(this.id, x | 0, y | 0, z | 0); return this; }
  place(x, y, z, state) { return __nuc.simPlace(this.id, x | 0, y | 0, z | 0, String(state)); }
  step(ticks = 1) { return JSON.parse(__nuc.simStep(this.id, Number(ticks) | 0)); }
  runChecked(ticks = 1) { return JSON.parse(__flow.simRunChecked(this.id, Number(ticks))); }
  settle(budget = 120) { return JSON.parse(__nuc.simSettle(this.id, Number(budget) | 0)); }
  hasBlockCollision(box) { return Boolean(__flow.simHasBlockCollision(this.id, JSON.stringify(box))); }
  measureAperture(box, ticks, requiredTicks = 1) {
    return JSON.parse(__flow.simMeasureAperture(this.id, JSON.stringify(box), Number(ticks), Number(requiredTicks)));
  }
  get(x, y, z) { return __nuc.simGet(this.id, x | 0, y | 0, z | 0); }
  probes(positions) { return JSON.parse(__flow.simProbesJson(this.id, JSON.stringify(positions || []))); }
  snapshot() { return JSON.parse(__flow.simSnapshotJson(this.id)); }
  checkpoint() { return __flow.simCheckpoint(this.id); }
  restore(id) { __flow.simRestore(this.id, Number(id) >>> 0); return this; }
  changes(fromIndex = 0) { return JSON.parse(__flow.simChangesJson(this.id, Number(fromIndex) | 0)); }
  changesCount() { return __flow.simChangesCount(this.id); }
  clearChanges() { return Boolean(__flow.simClearChanges(this.id)); }
  events() { return JSON.parse(__flow.simEventsJson(this.id)); }
  recordUpdates(on = true) { __flow.simRecordUpdates(this.id, Boolean(on)); return this; }
  clearUpdates() { __flow.simClearUpdates(this.id); return this; }
  updatesCount() { return __flow.simUpdatesCount(this.id); }
  updates(fromTick = 0, toTick = -1) {
    const lo = Number(fromTick);
    const hi = toTick === undefined || toTick === null || Number(toTick) < 0 ? -1 : Number(toTick);
    return JSON.parse(__flow.simUpdatesJson(this.id, lo, hi));
  }
  movingBlocks() { return JSON.parse(__flow.simMovingBlocksJson(this.id)); }
  entities() { return JSON.parse(__flow.simEntitiesJson(this.id)); }
  region(box) { return JSON.parse(__flow.simRegionJson(this.id, JSON.stringify(box))); }
  watch(box) {
    const wid = __flow.simWatchAdd(this.id, JSON.stringify(box));
    return new SimWatcher(this.id, wid);
  }
  bake(name = "sim_snapshot") { return new Build(__nuc.simBake(this.id, String(name))); }
  recordTimeline() { __flow.simRecordTimeline(this.id); return this; }
  stopTimeline() { __flow.simStopTimeline(this.id); return this; }
  tickCount() { return __flow.simTickCount(this.id); }
  machineGraph() { return JSON.parse(__flow.simMachineGraphJson(this.id)); }
  timelineActivity() { return JSON.parse(__flow.simTimelineActivityJson(this.id)); }
  bakeTo(build) {
    const bid = build instanceof Build ? build.id : String(build);
    __flow.simBakeTo(this.id, bid);
    return build;
  }
}

function __snapshotMap(sim) {
  const m = new Map();
  for (const row of sim.snapshot()) {
    m.set(row.pos[0] + "," + row.pos[1] + "," + row.pos[2], row.state);
  }
  return m;
}

function __snapshotDiffCount(a, b) {
  let diffs = 0;
  for (const [k, v] of a.entries()) {
    if (b.get(k) !== v) diffs++;
  }
  for (const k of b.keys()) {
    if (!a.has(k)) diffs++;
  }
  return diffs;
}

function __largestRectOnGrid(cells) {
  if (cells.length === 0) return null;
  let minU = Infinity, maxU = -Infinity, minV = Infinity, maxV = -Infinity;
  const set = new Set();
  for (const [u, v] of cells) {
    if (u < minU) minU = u;
    if (u > maxU) maxU = u;
    if (v < minV) minV = v;
    if (v > maxV) maxV = v;
    set.add(u + "," + v);
  }
  const cols = maxU - minU + 1;
  const rows = maxV - minV + 1;
  const heights = new Int32Array(cols);
  let best = null;
  for (let r = 0; r < rows; r++) {
    const v = minV + r;
    for (let c = 0; c < cols; c++) {
      heights[c] = set.has((minU + c) + "," + v) ? heights[c] + 1 : 0;
    }
    const stack = [];
    for (let c = 0; c <= cols; c++) {
      const h = c === cols ? 0 : heights[c];
      while (stack.length > 0 && heights[stack[stack.length - 1]] > h) {
        const top = stack.pop();
        const rh = heights[top];
        const left = stack.length === 0 ? 0 : stack[stack.length - 1] + 1;
        const rw = c - left;
        const area = rw * rh;
        const score = area * 1000 - Math.abs(rw - rh);
        if (!best || score > best.score) {
          best = {
            score,
            area,
            w: rw,
            h: rh,
            u0: minU + left,
            u1: minU + c - 1,
            v0: v - rh + 1,
            v1: v,
          };
        }
      }
      stack.push(c);
    }
  }
  return best;
}

const Measure = {
  findInputs(sim) {
    const out = [];
    for (const row of sim.snapshot()) {
      const base = row.state.split("[")[0];
      const info = Blocks.info(base);
      let kind = null;
      if (info && info.kind === "minecraft:lever") kind = "lever";
      else if (info && info.kind === "minecraft:button") kind = "button";
      if (kind) {
        out.push({
          pos: row.pos,
          kind,
          block: base,
          state: row.state,
          powered: row.state.includes("powered=true"),
        });
      }
    }
    return out;
  },

  ticksUntilClear(sim, box, opts = {}) {
    const mode = opts.mode === "air" ? "air" : "passable";
    const maxTicks = Math.max(1, Number(opts.maxTicks ?? 200) | 0);
    const stableTicks = Math.max(1, Number(opts.stableTicks ?? 1) | 0);
    const requireBlockedFirst = Boolean(opts.requireBlockedFirst);
    const stopOnStable = opts.stopOnStable !== false;

    if (mode !== "air") {
      const startTick = sim.tickCount();
      const rep = JSON.parse(__flow.simWaitForClear(
        sim.id,
        JSON.stringify(box),
        maxTicks,
        stableTicks,
        stopOnStable,
        requireBlockedFirst
      ));
      return {
        reached: Boolean(rep.reached),
        ticks: rep.ticks,
        firstTick: rep.firstClearTick,
        stableClearTick: rep.stableClearTick,
        elapsed: sim.tickCount() - startTick,
        quiescent: sim.quiescent(),
        refusal: rep.refusal || null,
        final: sim.region(box),
      };
    }

    const check = (s) => s.allAir;
    const startTick = sim.tickCount();
    let cur = sim.region(box);
    let sawBlocked = !check(cur);
    if (!requireBlockedFirst && check(cur) && stableTicks === 1) {
      return { reached: true, ticks: 0, firstTick: 0, stableClearTick: 0, elapsed: 0, quiescent: sim.quiescent(), refusal: null, final: cur };
    }
    let streak = (!requireBlockedFirst && check(cur)) ? 1 : 0;
    let firstTick = streak > 0 ? 0 : null;
    for (let t = 1; t <= maxTicks; t++) {
      const stepRes = sim.step(1);
      if (stepRes.refusal) {
        return { reached: false, ticks: null, firstTick, stableClearTick: null, elapsed: sim.tickCount() - startTick, quiescent: sim.quiescent(), refusal: stepRes.refusal, final: sim.region(box) };
      }
      cur = sim.region(box);
      if (check(cur)) {
        if (!requireBlockedFirst || sawBlocked) {
          if (firstTick === null) firstTick = t;
          streak++;
          if (streak >= stableTicks) {
            return {
              reached: true,
              ticks: t - stableTicks + 1,
              firstTick,
              stableClearTick: t - stableTicks + 1,
              elapsed: sim.tickCount() - startTick,
              quiescent: sim.quiescent(),
              refusal: null,
              final: cur,
            };
          }
        }
      } else {
        sawBlocked = true;
        streak = 0;
      }
    }
    return {
      reached: false,
      ticks: null,
      firstTick,
      stableClearTick: null,
      elapsed: sim.tickCount() - startTick,
      quiescent: sim.quiescent(),
      refusal: sim.refusal(),
      final: cur,
    };
  },

  ticksUntilSolid(sim, box, opts = {}) {
    const maxTicks = Math.max(1, Number(opts.maxTicks ?? 200) | 0);
    const stableTicks = Math.max(1, Number(opts.stableTicks ?? 1) | 0);
    const stopOnStable = opts.stopOnStable !== false;
    const startTick = sim.tickCount();
    const rep = JSON.parse(__flow.simWaitForSolid(
      sim.id,
      JSON.stringify(box),
      maxTicks,
      stableTicks,
      stopOnStable
    ));
    return {
      reached: Boolean(rep.reached),
      ticks: rep.ticks,
      firstTick: rep.firstClearTick,
      stableSolidTick: rep.stableClearTick,
      elapsed: sim.tickCount() - startTick,
      quiescent: sim.quiescent(),
      refusal: rep.refusal || null,
      final: sim.region(box),
    };
  },

  waitUntilQuiet(sim, opts = {}) {
    const maxTicks = Math.max(1, Number(opts.maxTicks ?? 3000) | 0);
    const quietWindow = Math.max(1, Number(opts.quietWindow ?? 120) | 0);
    return JSON.parse(__flow.simWaitForBlockQuiet(sim.id, maxTicks, quietWindow));
  },

  runCycles(sim, inputPos, opts = {}) {
    const [ix, iy, iz] = Array.isArray(inputPos) ? inputPos : [inputPos.x, inputPos.y, inputPos.z];
    const cycles = Math.max(1, Number(opts.cycles ?? 2) | 0);
    const settleBudget = Math.max(1, Number(opts.settleBudget ?? 200) | 0);
    const quietWindow = Math.max(1, Number(opts.quietWindow ?? 60) | 0);
    const startMap = __snapshotMap(sim);
    const returnedToStart = [];
    const diffsPerCycle = [];
    const phaseATicks = [];
    const phaseBTicks = [];

    for (let c = 0; c < cycles; c++) {
      const t0 = sim.tickCount();
      sim.use(ix, iy, iz);
      JSON.parse(__flow.simWaitForBlockQuiet(sim.id, settleBudget, quietWindow));
      phaseATicks.push(sim.tickCount() - t0);

      const t1 = sim.tickCount();
      sim.use(ix, iy, iz);
      JSON.parse(__flow.simWaitForBlockQuiet(sim.id, settleBudget, quietWindow));
      phaseBTicks.push(sim.tickCount() - t1);

      const curMap = __snapshotMap(sim);
      const diffs = __snapshotDiffCount(startMap, curMap);
      diffsPerCycle.push(diffs);
      returnedToStart.push(diffs === 0 && sim.movingBlocks().length === 0);
    }

    return {
      cycles,
      repeatable: returnedToStart.every(Boolean),
      returnedToStart,
      diffsPerCycle,
      phaseATicks,
      phaseBTicks,
      quiescent: sim.quiescent(),
    };
  },

  detectOpening(sim, inputPos, opts = {}) {
    const [ix, iy, iz] = Array.isArray(inputPos) ? inputPos : [inputPos.x, inputPos.y, inputPos.z];
    const settleBudget = Math.max(1, Number(opts.settleBudget ?? 250) | 0);
    const quietWindow = Math.max(1, Number(opts.quietWindow ?? 40) | 0);
    const cp = sim.checkpoint();
    const mapA = __snapshotMap(sim);
    const colA = new Map();
    for (const [k] of mapA.entries()) {
      const [x, y, z] = k.split(",").map(Number);
      colA.set(k, sim.hasBlockCollision([x, y, z, x, y, z]));
    }

    sim.use(ix, iy, iz);
    try {
      JSON.parse(__flow.simWaitForBlockQuiet(sim.id, settleBudget, quietWindow));
    } catch (e) {
      sim.restore(cp);
      throw e;
    }
    const mapB = __snapshotMap(sim);
    const colB = new Map();
    for (const [k] of mapB.entries()) {
      const [x, y, z] = k.split(",").map(Number);
      colB.set(k, sim.hasBlockCollision([x, y, z, x, y, z]));
    }

    sim.restore(cp);

    const MECHANICAL_KINDS = new Set([
      "minecraft:piston_base",
      "minecraft:piston_head",
      "minecraft:moving_piston",
      "minecraft:slime",
      "minecraft:honey",
      "minecraft:powered",
      "minecraft:observer",
      "minecraft:dropper",
      "minecraft:dispenser",
      "minecraft:hopper",
      "minecraft:comparator",
      "minecraft:repeater",
      "minecraft:redstone_wire",
      "minecraft:redstone_lamp",
      "minecraft:target",
    ]);

    const allKeys = new Set([...mapA.keys(), ...mapB.keys()]);
    const openedAll = [];
    const closedAll = [];
    const openedPanel = [];
    const closedPanel = [];
    const infoCache = new Map();
    const getKind = (base) => {
      if (!infoCache.has(base)) {
        const f = Blocks.info(base);
        infoCache.set(base, f ? f.kind : null);
      }
      return infoCache.get(base);
    };
    for (const k of allKeys) {
      const solidA = Boolean(colA.get(k));
      const solidB = Boolean(colB.get(k));
      if (solidA && !solidB) {
        const [x, y, z] = k.split(",").map(Number);
        const base = (mapA.get(k) || "minecraft:air").split("[")[0];
        openedAll.push([x, y, z, base]);
        if (!MECHANICAL_KINDS.has(getKind(base))) openedPanel.push([x, y, z, base]);
      } else if (!solidA && solidB) {
        const [x, y, z] = k.split(",").map(Number);
        const base = (mapB.get(k) || "minecraft:air").split("[")[0];
        closedAll.push([x, y, z, base]);
        if (!MECHANICAL_KINDS.has(getKind(base))) closedPanel.push([x, y, z, base]);
      }
    }

    const pickBest = (cells) => {
      if (cells.length === 0) return null;
      let best = null;
      const tryList = (subset, uniformBonus) => {
        const byZ = new Map();
        const byX = new Map();
        const byY = new Map();
        for (const [x, y, z] of subset) {
          if (!byZ.has(z)) byZ.set(z, []);
          byZ.get(z).push([x, y]);
          if (!byX.has(x)) byX.set(x, []);
          byX.get(x).push([z, y]);
          if (!byY.has(y)) byY.set(y, []);
          byY.get(y).push([x, z]);
        }
        for (const [z, pts] of byZ.entries()) {
          const r = __largestRectOnGrid(pts);
          if (r) {
            const rank = r.area * 10000 + uniformBonus + 100 - Math.abs(r.w - r.h);
            if (!best || rank > best.rank) {
              best = { rank, area: r.area, width: r.w, height: r.h, axis: "z", box: [r.u0, r.v0, z, r.u1, r.v1, z] };
            }
          }
        }
        for (const [x, pts] of byX.entries()) {
          const r = __largestRectOnGrid(pts);
          if (r) {
            const rank = r.area * 10000 + uniformBonus + 100 - Math.abs(r.w - r.h);
            if (!best || rank > best.rank) {
              best = { rank, area: r.area, width: r.w, height: r.h, axis: "x", box: [x, r.v0, r.u0, x, r.v1, r.u1] };
            }
          }
        }
        for (const [y, pts] of byY.entries()) {
          const r = __largestRectOnGrid(pts);
          if (r) {
            const rank = r.area * 10000 + uniformBonus - Math.abs(r.w - r.h);
            if (!best || rank > best.rank) {
              best = { rank, area: r.area, width: r.w, height: r.h, axis: "y", box: [r.u0, y, r.v0, r.u1, y, r.v1] };
            }
          }
        }
      };

      // Group by material first so a uniform panel (quartz/glass/planks) wins over mixed shapes.
      const byBlock = new Map();
      for (const c of cells) {
        if (!byBlock.has(c[3])) byBlock.set(c[3], []);
        byBlock.get(c[3]).push(c);
      }
      for (const subset of byBlock.values()) {
        tryList(subset, 500);
      }
      tryList(cells, 0);
      return best;
    };

    const bestOpened = pickBest(openedPanel) || pickBest(openedAll);
    const bestClosed = pickBest(closedPanel) || pickBest(closedAll);

    let best = null;
    let initialState = null;
    let toggledCells = 0;
    if (bestOpened && (!bestClosed || bestOpened.rank >= bestClosed.rank)) {
      best = bestOpened;
      initialState = "closed";
      toggledCells = openedAll.length;
    } else if (bestClosed) {
      best = bestClosed;
      initialState = "open";
      toggledCells = closedAll.length;
    }

    if (!best) {
      return { found: false, box: null, width: 0, height: 0, axis: null, initialState: null, toggledCells: 0 };
    }
    return {
      found: true,
      box: best.box,
      width: best.width,
      height: best.height,
      axis: best.axis,
      initialState,
      toggledCells,
    };
  },
};

class BuildAnimation {
  constructor(id) { this.__handleId = id; this.__handleKind = "animation"; this.id = id; }
  static create(name = "animation") { return new BuildAnimation(__flow.animCreate(String(name))); }
  setDropAndPop(durationMs = 600, height = 8) { __flow.animSetDropAndPop(this.id, Number(durationMs), Number(height)); return this; }
  setStepMs(ms) { __flow.animSetStepMs(this.id, Number(ms)); return this; }
  setBlock(x, y, z, block) { __flow.animSetBlock(this.id, x | 0, y | 0, z | 0, String(block)); return this; }
  groupCount() { return __flow.animGroupCount(this.id); }
  durationMs() { return __flow.animDurationMs(this.id); }
  frame(timeMs) { return JSON.parse(__flow.animFrameJson(this.id, Number(timeMs))); }
  frameJson(timeMs) { return __flow.animFrameJson(this.id, Number(timeMs)); }
  toBuild() { return new Build(__flow.animToBuild(this.id)); }
}

const world = { create: (name = "build") => Build.create(name) };
function preview(build, label = "Preview") {
  const bid = build instanceof Build ? build.id : String(build);
  return { schemId: bid, label: String(label), blocks: build instanceof Build ? build.blockCount() : 0 };
}
function ask(prompt, options = ["Continue"]) {
  return Array.isArray(options) && options.length > 0 ? options[0] : "Continue";
}

const __IMAGE_PALETTES = {
  grayscale: [[0, 0, 0, 0], [1, 255, 255, 255]],
  viridis: [[0, 68, 1, 84], [0.25, 59, 82, 139], [0.5, 33, 145, 140], [0.75, 94, 201, 98], [1, 253, 231, 37]],
  terrain: [[0, 18, 49, 89], [0.35, 60, 110, 160], [0.45, 194, 178, 128], [0.6, 76, 140, 74], [0.8, 110, 95, 80], [1, 245, 245, 245]],
  magma: [[0, 0, 0, 4], [0.33, 87, 16, 110], [0.66, 222, 73, 104], [1, 252, 253, 191]],
};
function __samplePalette(stops, t) {
  const c = Math.max(0, Math.min(1, t));
  for (let i = 1; i < stops.length; i++) {
    if (c <= stops[i][0]) {
      const [t0, r0, g0, b0] = stops[i - 1];
      const [t1, r1, g1, b1] = stops[i];
      const f = t1 === t0 ? 0 : (c - t0) / (t1 - t0);
      return [Math.round(r0 + (r1 - r0) * f), Math.round(g0 + (g1 - g0) * f), Math.round(b0 + (b1 - b0) * f)];
    }
  }
  const last = stops[stops.length - 1];
  return [last[1], last[2], last[3]];
}

class Image {
  constructor(width, height, data) {
    this.__isImage = true;
    this.width = width | 0;
    this.height = height | 0;
    if (this.width <= 0 || this.height <= 0) {
      throw new RangeError("Image dimensions must be positive (" + this.width + "x" + this.height + ")");
    }
    const byteLen = this.width * this.height * 4;
    if (data instanceof Uint8Array) {
      this.data = data;
    } else if (byteLen <= 64_000_000) {
      this.data = new Uint8Array(byteLen);
    } else {
      throw new RangeError("Image " + this.width + "x" + this.height + " exceeds 64 MB buffer limit.");
    }
  }
  static create(width, height) { return new Image(width, height); }
  static blank(width = 1, height = 1) { return new Image(Math.max(1, width), Math.max(1, height)); }
  static measureText(str, opts = {}) {
    return JSON.parse(__flow.imageMeasureText(String(str ?? ""), JSON.stringify(opts ?? {})));
  }
  static palettes() { return Object.keys(__IMAGE_PALETTES); }
  static ramp(stops, t) {
    if (!stops || stops.length === 0) return [0, 0, 0];
    if (stops.length === 1) return stops[0];
    const c = Math.max(0, Math.min(1, t));
    const s = c * (stops.length - 1);
    const i = Math.min(stops.length - 2, Math.floor(s));
    const f = s - i;
    const a = stops[i], b = stops[i + 1];
    return [Math.round(a[0] + (b[0] - a[0]) * f), Math.round(a[1] + (b[1] - a[1]) * f), Math.round(a[2] + (b[2] - a[2]) * f)];
  }
  static fromField(field, palette = "viridis", options = {}) {
    if (field instanceof Grid) {
      field.__flush();
      const rgba = __flow.gridToRgba(field.id, String(palette || "viridis"));
      return new Image(field.width, field.height, rgba);
    }
    const h = Array.isArray(field) ? field.length : 0;
    const w = h > 0 && Array.isArray(field[0]) ? field[0].length : 0;
    if (w === 0 || h === 0) return Image.blank();
    let lo = Infinity, hi = -Infinity;
    if (options.normalize !== false) {
      for (let z = 0; z < h; z++) for (let x = 0; x < w; x++) {
        const v = field[z][x];
        if (v < lo) lo = v;
        if (v > hi) hi = v;
      }
    } else { lo = 0; hi = 1; }
    const span = hi === lo ? 1 : hi - lo;
    const stops = __IMAGE_PALETTES[palette] || __IMAGE_PALETTES.viridis;
    const img = new Image(w, h);
    for (let z = 0; z < h; z++) {
      for (let x = 0; x < w; x++) {
        const [r, g, b] = __samplePalette(stops, (field[z][x] - lo) / span);
        img.setPixel(x, z, r, g, b, 255);
      }
    }
    return img;
  }
  setPixel(x, y, r, g, b, a = 255) {
    if (x < 0 || y < 0 || x >= this.width || y >= this.height) return this;
    const i = (y * this.width + x) * 4;
    this.data[i] = r & 255; this.data[i + 1] = g & 255; this.data[i + 2] = b & 255; this.data[i + 3] = a & 255;
    return this;
  }
  getPixel(x, y) {
    if (x < 0 || y < 0 || x >= this.width || y >= this.height) return [0, 0, 0, 0];
    const i = (y * this.width + x) * 4;
    return [this.data[i], this.data[i + 1], this.data[i + 2], this.data[i + 3]];
  }
  fill(r, g, b, a = 255) {
    const d = this.data;
    const rb = r & 255, gb = g & 255, bb = b & 255, ab = a & 255;
    for (let i = 0; i < d.length; i += 4) {
      d[i] = rb; d[i + 1] = gb; d[i + 2] = bb; d[i + 3] = ab;
    }
    return this;
  }
  fillRect(x, y, w, h, r, g, b, a = 255) {
    const x0 = Math.max(0, x | 0);
    const y0 = Math.max(0, y | 0);
    const x1 = Math.min(this.width, (x | 0) + (w | 0));
    const y1 = Math.min(this.height, (y | 0) + (h | 0));
    const rb = r & 255, gb = g & 255, bb = b & 255, ab = a & 255;
    const d = this.data;
    const stride = this.width * 4;
    for (let py = y0; py < y1; py++) {
      let idx = py * stride + x0 * 4;
      for (let px = x0; px < x1; px++) {
        d[idx] = rb; d[idx + 1] = gb; d[idx + 2] = bb; d[idx + 3] = ab;
        idx += 4;
      }
    }
    return this;
  }
  text(x, y, str, opts = {}) {
    __flow.imageDrawText(
      this.data,
      String(str ?? ""),
      JSON.stringify({ width: this.width, height: this.height, x: Number(x) || 0, y: Number(y) || 0, opts: opts ?? {} })
    );
    return this;
  }
  blit(src, x = 0, y = 0, opts = {}) {
    if (!src || !src.data) return this;
    const ow = opts && opts.width ? Number(opts.width) | 0 : 0;
    const oh = opts && opts.height ? Number(opts.height) | 0 : 0;
    __flow.imageBlit(
      this.data,
      src.data,
      JSON.stringify([this.width | 0, this.height | 0, src.width | 0, src.height | 0, Math.round(Number(x) || 0), Math.round(Number(y) || 0), ow, oh])
    );
    return this;
  }
  drawBlock(x, y, size, blockId, opts = {}) {
    const s = Math.max(4, Math.min(256, Math.round(Number(size) || 32)));
    const icon = Blocks.icon(blockId, s, opts);
    return this.blit(icon, x, y);
  }
}

const Progress = {
  report(percent, message = "") { __flow.progress(Number(percent), String(message)); },
  tick(index, total, message = "") { if (total > 0) __flow.progress((index / total) * 100, String(message)); },
  step(current, total, message = "") { this.tick(current, total, message); },
  log(message) { __flow.log("info", String(message)); },
};
function progress(fraction, message = "") {
  __flow.progress(Math.max(0, Math.min(1, Number(fraction))) * 100, String(message));
}
const Logger = {
  log(...args) { __flow.log("info", args.map(String).join(" ")); },
  info(...args) { __flow.log("info", args.map(String).join(" ")); },
  warn(...args) { __flow.log("warn", args.map(String).join(" ")); },
  error(...args) { __flow.log("error", args.map(String).join(" ")); },
  debug(...args) { __flow.log("debug", args.map(String).join(" ")); },
};
const console = Logger;

const Random = {
  hash2(x, z, seed = 0) {
    let h = (Math.imul(x | 0, 374761393) + Math.imul(z | 0, 668265263) + Math.imul(seed | 0, 1442695041)) | 0;
    h = Math.imul(h ^ (h >>> 13), 1274126177);
    return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
  },
  hash3(x, y, z, seed = 0) {
    let h = (Math.imul(x | 0, 374761393) + Math.imul(y | 0, 668265263) + Math.imul(z | 0, 2147483647) + Math.imul(seed | 0, 1442695041)) | 0;
    h = Math.imul(h ^ (h >>> 13), 1274126177);
    return ((h ^ (h >>> 16)) >>> 0) / 4294967296;
  },
  seeded(seed = 1) {
    let s = (seed | 0) || 1;
    return () => {
      s = (s + 0x6D2B79F5) | 0;
      let t = Math.imul(s ^ (s >>> 15), 1 | s);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  },
};

const Calculator = {
  PI: Math.PI,
  E: Math.E,
  TAU: Math.PI * 2,
  clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); },
  lerp(a, b, t) { return a + (b - a) * t; },
  remap(v, inMin, inMax, outMin, outMax) {
    const t = inMax === inMin ? 0 : (v - inMin) / (inMax - inMin);
    return outMin + (outMax - outMin) * t;
  },
  degToRad(d) { return (d * Math.PI) / 180; },
  radToDeg(r) { return (r * 180) / Math.PI; },
  distance2D(x1, y1, x2, y2) { return Math.hypot(x2 - x1, y2 - y1); },
  distance3D(x1, y1, z1, x2, y2, z2) { return Math.hypot(x2 - x1, y2 - y1, z2 - z1); },
};

const Easing = {
  linear: (t) => t,
  easeInQuad: (t) => t * t,
  easeOutQuad: (t) => t * (2 - t),
  easeInOutQuad: (t) => (t < 0.5 ? 2 * t * t : -1 + (4 - 2 * t) * t),
  smoothstep: (t) => { const c = Math.max(0, Math.min(1, t)); return c * c * (3 - 2 * c); },
};

const Table = {
  toCsv(rows) {
    if (!Array.isArray(rows) || rows.length === 0) return "";
    const cols = Object.keys(rows[0]);
    const esc = (v) => {
      const s = v == null ? "" : String(v);
      return /[",\n]/.test(s) ? '"' + s.replace(/"/g, '""') + '"' : s;
    };
    return [cols.join(","), ...rows.map((r) => cols.map((c) => esc(r[c])).join(","))].join("\n");
  },
};

const Bytes = {
  read(file) {
    if (file instanceof Uint8Array) return file;
    if (typeof file === "string") return __flow.bytesFromBase64(file);
    if (!file || typeof file !== "object") throw new Error("Choose a file first.");
    if (file.data instanceof Uint8Array) return file.data;
    if (typeof file.data === "string") return __flow.bytesFromBase64(file.data);
    if (typeof file.base64 === "string") return __flow.bytesFromBase64(file.base64);
    if (Array.isArray(file.data)) return Uint8Array.from(file.data);
    throw new Error("The file has no readable bytes.");
  },
  text(bytes) {
    return __flow.bytesToUtf8(Bytes.read(bytes));
  },
  fromBase64: (b64) => __flow.bytesFromBase64(String(b64 ?? "")),
  toBase64: (bytes) => __flow.bytesToBase64(bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes ?? [])),
  fromUtf8: (text) => __flow.bytesFromUtf8(String(text ?? "")),
  toUtf8: (bytes) => __flow.bytesToUtf8(bytes instanceof Uint8Array ? bytes : Bytes.read(bytes)),
  fromHex: (hex) => {
    const clean = String(hex ?? "").replace(/[^0-9a-fA-F]/g, "");
    const out = new Uint8Array(Math.floor(clean.length / 2));
    for (let i = 0; i < out.length; i++) out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
    return out;
  },
  toHex: (bytes) => {
    const arr = bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes ?? []);
    let out = "";
    for (let i = 0; i < arr.length; i++) out += arr[i].toString(16).padStart(2, "0");
    return out;
  },
  concat: (...chunks) => {
    let total = 0;
    const list = chunks.map((c) => (c instanceof Uint8Array ? c : Uint8Array.from(c ?? [])));
    for (const c of list) total += c.length;
    const out = new Uint8Array(total);
    let offset = 0;
    for (const c of list) { out.set(c, offset); offset += c.length; }
    return out;
  },
};

const Blocks = {
  image(file, width) {
    const raw = Bytes.read(file);
    const res = __flow.blocksImage(raw, width ? Number(width) | 0 : 0);
    return new Image(res.width, res.height, res.data);
  },
  skin(username) {
    const res = __flow.blocksSkin(String(username ?? ""));
    return {
      username: String(username ?? ""),
      slim: Boolean(res.slim),
      image: new Image(res.width, res.height, res.data),
    };
  },
  palette(choice) {
    const res = JSON.parse(__flow.blocksPalette(JSON.stringify(choice ?? {})));
    return { palette: new Palette(res.paletteId), ids: res.ids, replace: res.replace };
  },
  pixelArt(image, palette, orientationOrOpts, dither) {
    const palId = palette instanceof Palette
      ? palette.id
      : (palette && typeof palette === "object"
          ? (palette.palette instanceof Palette ? palette.palette.id : String(palette.palette || ""))
          : String(palette || ""));
    const replace = (palette && typeof palette === "object" && palette.replace) ? palette.replace : {};
    let opts = {};
    if (typeof orientationOrOpts === "string") {
      opts.orientation = orientationOrOpts;
      if (dither !== undefined) opts.dither = dither;
    } else if (orientationOrOpts && typeof orientationOrOpts === "object") {
      opts = { ...orientationOrOpts };
    }
    opts.replace = replace;
    const data = image.data instanceof Uint8Array ? image.data : Uint8Array.from(image.data || []);
    return new Build(__flow.blocksPixelArt(data, image.width | 0, image.height | 0, palId, JSON.stringify(opts)));
  },
  measure(build) {
    const bid = build instanceof Build ? build.id : (build && typeof build === "object" && typeof build.id === "string" ? build.id : String(build));
    return JSON.parse(__flow.blocksMeasure(bid));
  },
  info(block) {
    if (block == null || block === "") return null;
    return JSON.parse(__flow.blocksInfo(String(block)));
  },
  materials(build) {
    const bid = build instanceof Build ? build.id : (build && typeof build === "object" && typeof build.id === "string" ? build.id : String(build));
    return JSON.parse(__flow.blocksMaterials(bid));
  },
  icon(blockId, size = 32, opts = {}) {
    const s = Math.max(4, Math.min(256, Math.round(Number(size) || 32)));
    const packRaw = opts && opts.pack ? Bytes.read(opts.pack) : null;
    const rgba = __flow.blocksIcon(String(blockId ?? ""), s, packRaw);
    return new Image(s, s, rgba);
  },
  export(build, format = "schem") {
    const bid = build instanceof Build ? build.id : (build && typeof build === "object" && typeof build.id === "string" ? build.id : String(build));
    const res = __flow.blocksExport(bid, String(format ?? "schem"));
    return res;
  },
  voxelizeModel(file, palette, opts = {}) {
    const raw = Bytes.read(file);
    const filename = (file && typeof file === "object" && file.name) ? String(file.name) : "model.glb";
    const palId = palette instanceof Palette
      ? palette.id
      : (palette && typeof palette === "object" && palette.palette instanceof Palette ? palette.palette.id : "");
    const res = JSON.parse(__flow.blocksVoxelizeModel(raw, filename, palId, JSON.stringify(opts ?? {})));
    return { schematic: new Build(res.schematicId), planned_dimensions: res.planned_dimensions };
  },
  extrudeFootprints(buildings, baseBlock = "minecraft:grass_block", name = "Building footprints") {
    return new Build(__flow.blocksExtrudeFootprints(JSON.stringify(buildings || []), String(baseBlock), String(name)));
  },
};

const Schemati = {
  searchSchematics: (opts) => JSON.parse(__flow.schematiSearch(JSON.stringify(opts ?? {}))),
  async getSchematic(idOrSlug, opts) {
    return new Build(__flow.schematiGetSchematic(String(idOrSlug), JSON.stringify(opts ?? {})));
  },
  getSchematicData: (idOrSlug, opts) => JSON.parse(__flow.schematiGetSchematicData(String(idOrSlug), JSON.stringify(opts ?? {}))),
  getTags: () => JSON.parse(__flow.schematiGetTags()),
  uploadSchematic(schematic, opts) {
    const bid = schematic instanceof Build ? schematic.id : String(schematic);
    return JSON.parse(__flow.schematiUploadSchematic(bid, JSON.stringify(opts ?? {})));
  },
  async loadSchematic(idOrSlug) {
    const res = JSON.parse(__flow.schematiLoadSchematic(String(idOrSlug)));
    return { schematic: new Build(res.schematicId), name: res.name };
  },
  displayId: (item) => (item && (item.shortId || item.id)) ? String(item.shortId || item.id) : "",
};

function __mcXyz(pos) { return Array.isArray(pos) ? pos : [pos.x, pos.y, pos.z]; }
function __snbt(v) {
  if (Array.isArray(v)) return "[" + v.map(__snbt).join(",") + "]";
  if (v && typeof v === "object") return "{" + Object.entries(v).map(([k, val]) => k + ":" + __snbt(val)).join(",") + "}";
  if (typeof v === "number") return Number.isInteger(v) ? String(v) : v + "f";
  return '"' + String(v).replace(/"/g, '\\"') + '"';
}
class McfunctionBuilder {
  constructor() { this._lines = []; }
  comment(text) { this._lines.push("# " + String(text)); return this; }
  raw(cmd) { this._lines.push(String(cmd)); return this; }
  setblock(pos, block, relative = true) {
    const [x, y, z] = __mcXyz(pos);
    const p = relative ? ("~" + x + " ~" + y + " ~" + z) : (x + " " + y + " " + z);
    this._lines.push("setblock " + p + " " + __normalizeBlock(block));
    return this;
  }
  fill(from, to, block, relative = true) {
    const [x1, y1, z1] = __mcXyz(from);
    const [x2, y2, z2] = __mcXyz(to);
    const fmt = (x, y, z) => (relative ? ("~" + x + " ~" + y + " ~" + z) : (x + " " + y + " " + z));
    this._lines.push("fill " + fmt(x1, y1, z1) + " " + fmt(x2, y2, z2) + " " + __normalizeBlock(block));
    return this;
  }
  summonBlockDisplay(pos, block, scale = 0.1, tag) {
    const [x, y, z] = __mcXyz(pos);
    const nbt = {
      block_state: { Name: __normalizeBlock(block) },
      transformation: { left_rotation: [0, 0, 0, 1], right_rotation: [0, 0, 0, 1], translation: [x, y, z], scale: [scale, scale, scale] },
    };
    if (tag) nbt.Tags = [tag];
    this._lines.push("summon block_display ~ ~ ~ " + __snbt(nbt));
    return this;
  }
  killTagged(tag) { this._lines.push("kill @e[tag=" + String(tag) + "]"); return this; }
  size() { return this._lines.length; }
  toString() { return this._lines.join("\n") + "\n"; }
}
const Mcfunction = { builder: () => new McfunctionBuilder() };

function __requireNonEmptyString(val, label) {
  if (typeof val !== "string" || !val.trim()) {
    throw new TypeError(label + " must be a non-empty string");
  }
  return val.trim();
}
function __clonePlainJson(val) {
  return val === undefined ? undefined : JSON.parse(JSON.stringify(val));
}
class EffectsBuilder {
  constructor() { this._items = []; }
  setField(field, value, opts) {
    const f = __requireNonEmptyString(field, "effects.setField(field)");
    const entry = { type: "set_field", field: f, value: __clonePlainJson(value === undefined ? null : value) };
    if (opts && typeof opts === "object") {
      if (opts.measured !== undefined) entry.measured = Boolean(opts.measured);
      if (typeof opts.note === "string" && opts.note.trim()) entry.note = opts.note.trim();
    }
    this._items.push(entry);
    return this;
  }
  addTag(tag, opts) {
    const t = __requireNonEmptyString(tag, "effects.addTag(tag)");
    const entry = { type: "add_tag", tag: t };
    if (opts && typeof opts === "object" && typeof opts.reason === "string" && opts.reason.trim()) {
      entry.reason = opts.reason.trim();
    }
    this._items.push(entry);
    return this;
  }
  removeTag(tag, opts) {
    const t = __requireNonEmptyString(tag, "effects.removeTag(tag)");
    const entry = { type: "remove_tag", tag: t };
    if (opts && typeof opts === "object" && typeof opts.reason === "string" && opts.reason.trim()) {
      entry.reason = opts.reason.trim();
    }
    this._items.push(entry);
    return this;
  }
  applyAction(action, opts) {
    const a = __requireNonEmptyString(action, "effects.applyAction(action)");
    const entry = { type: "apply_action", action: a };
    if (opts && typeof opts === "object") {
      if (opts.params !== undefined) entry.params = __clonePlainJson(opts.params);
      if (typeof opts.reason === "string" && opts.reason.trim()) entry.reason = opts.reason.trim();
    }
    this._items.push(entry);
    return this;
  }
  signOff(action, opts) {
    const a = __requireNonEmptyString(action, "effects.signOff(action)");
    const entry = {
      type: "sign_off",
      action: a,
      approved: opts && typeof opts === "object" && opts.approved !== undefined ? Boolean(opts.approved) : true,
    };
    if (opts && typeof opts === "object" && typeof opts.reason === "string" && opts.reason.trim()) {
      entry.reason = opts.reason.trim();
    }
    this._items.push(entry);
    return this;
  }
  fire(event, payload) {
    const ev = __requireNonEmptyString(event, "effects.fire(event)");
    const entry = { type: "fire_event", event: ev };
    if (payload !== undefined) entry.payload = __clonePlainJson(payload);
    this._items.push(entry);
    return this;
  }
  note(message, opts) {
    const msg = __requireNonEmptyString(message, "effects.note(message)");
    let visibility = "staff";
    if (opts && typeof opts === "object" && opts.visibility !== undefined) {
      const v = String(opts.visibility);
      if (v !== "staff" && v !== "owner" && v !== "public") {
        throw new TypeError("effects.note visibility must be 'staff', 'owner', or 'public'");
      }
      visibility = v;
    }
    this._items.push({ type: "note", message: msg, visibility });
    return this;
  }
  size() { return this._items.length; }
  clear() { this._items = []; return this; }
  toJSON() { return __clonePlainJson(this._items); }
}
const Effects = { create: () => new EffectsBuilder() };

function __normalizeEvent(raw) {
  const src = raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {};
  const defs = src.definitions && typeof src.definitions === "object" && !Array.isArray(src.definitions) ? src.definitions : {};
  return {
    ...src,
    type: typeof src.type === "string" ? src.type : "",
    item: src.item && typeof src.item === "object" && !Array.isArray(src.item) ? src.item : null,
    tags: Array.isArray(src.tags) ? src.tags.map(String) : [],
    fields: src.fields && typeof src.fields === "object" && !Array.isArray(src.fields) ? src.fields : {},
    actor: src.actor && typeof src.actor === "object" && !Array.isArray(src.actor) ? src.actor : null,
    definitions: {
      ...defs,
      tags: defs.tags !== undefined ? defs.tags : {},
      fields: defs.fields !== undefined ? defs.fields : {},
    },
  };
}

function __isDomainInstance(v) {
  return (
    v instanceof Build ||
    v instanceof Grid ||
    v instanceof Field ||
    v instanceof Material ||
    v instanceof Palette ||
    v instanceof Sim ||
    v instanceof BuildAnimation ||
    v instanceof Image ||
    v instanceof McfunctionBuilder ||
    v instanceof EffectsBuilder
  );
}

function __flushValueTree(v, depth = 0) {
  if (depth > 16 || v === null || v === undefined || typeof v !== "object") return;
  if (v instanceof Grid) { v.__flush(); return; }
  if (v instanceof Uint8Array || __isDomainInstance(v)) return;
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) __flushValueTree(v[i], depth + 1);
    return;
  }
  for (const k of Object.keys(v)) __flushValueTree(v[k], depth + 1);
}

function __normalizeScriptReturn(v) {
  __flushValueTree(v);
  if (v === undefined || v === null) return { output: v };
  if (v instanceof McfunctionBuilder) return { output: v.toString() };
  if (v instanceof EffectsBuilder) return { effects: v.toJSON() };
  if (typeof v !== "object" || Array.isArray(v) || v instanceof Uint8Array || __isDomainInstance(v)) {
    return { output: v };
  }
  if (("width" in v && "height" in v && "data" in v) || ("format" in v && ("data" in v || "base64" in v))) {
    return { output: v };
  }
  // Convert any nested McfunctionBuilder / EffectsBuilder properties to plain values
  for (const k of Object.keys(v)) {
    if (v[k] instanceof McfunctionBuilder) v[k] = v[k].toString();
    else if (v[k] instanceof EffectsBuilder) v[k] = v[k].toJSON();
  }
  return v;
}

function __makeInput(raw) {
  const bag = raw && typeof raw === "object" ? raw : {};
  const has = (name) => Object.prototype.hasOwnProperty.call(bag, name) && bag[name] !== undefined && bag[name] !== null;
  const optObj = (a, b) => (a && typeof a === "object" && !Array.isArray(a) ? a : b && typeof b === "object" && !Array.isArray(b) ? b : {});
  return {
    slider(name, opts) {
      const o = optObj(opts);
      const def = typeof o.default === "number" ? o.default : typeof opts === "number" ? opts : (typeof o.min === "number" ? o.min : 10);
      return has(name) ? Number(bag[name]) : def;
    },
    number(name, opts) {
      const o = optObj(opts);
      const def = typeof o.default === "number" ? o.default : typeof opts === "number" ? opts : 0;
      return has(name) ? Number(bag[name]) : def;
    },
    int(name, opts) { return Math.round(this.number(name, opts)); },
    float(name, opts) { return this.number(name, opts); },
    text(name, opts) {
      const o = optObj(opts);
      const def = typeof o.default === "string" ? o.default : typeof opts === "string" ? opts : "";
      return has(name) ? String(bag[name]) : def;
    },
    string(name, opts) { return this.text(name, opts); },
    toggle(name, opts) {
      const o = optObj(opts);
      const def = typeof o.default === "boolean" ? o.default : typeof opts === "boolean" ? opts : false;
      return has(name) ? Boolean(bag[name]) : def;
    },
    bool(name, opts) { return this.toggle(name, opts); },
    boolean(name, opts) { return this.toggle(name, opts); },
    choice(name, options, defaultVal) {
      const list = Array.isArray(options) ? options : (options && Array.isArray(options.options) ? options.options : []);
      const def = defaultVal !== undefined ? defaultVal : (options && typeof options === "object" && !Array.isArray(options) ? options.default : list[0]);
      return has(name) ? bag[name] : def;
    },
    select(name, options, defaultVal) { return this.choice(name, options, defaultVal); },
    block(name, defaultBlock) {
      const o = optObj(defaultBlock);
      const def = __normalizeBlock(typeof o.default === "string" ? o.default : typeof defaultBlock === "string" ? defaultBlock : "stone");
      return has(name) ? __normalizeBlock(bag[name]) : def;
    },
    palette(name, opts) {
      const o = optObj(opts);
      const def = o.default ?? (o.preset ? { preset: String(o.preset), include: [], exclude: [], replace: {} } : { preset: "solid", include: [], exclude: [], replace: {} });
      return has(name) ? bag[name] : def;
    },
    file(name) { return has(name) ? bag[name] : null; },
    username(name, def = "") { return has(name) ? String(bag[name]) : String(def); },
    vec3(name, def = [0, 0, 0]) { return has(name) ? bag[name] : def; },
    build(name) { return has(name) ? bag[name] : Build.create(name); },
    schematic(name) { return this.build(name); },
    grid(name) { return has(name) ? bag[name] : null; },
    field(name) { return has(name) ? bag[name] : null; },
    image(name) { return has(name) ? bag[name] : null; },
    any(name, def = null) { return has(name) ? bag[name] : def; },
    object(name, def = {}) { return has(name) && bag[name] && typeof bag[name] === "object" ? bag[name] : def; },
    event(name = "event", def) {
      if (name && typeof name === "object" && !Array.isArray(name)) {
        return __normalizeEvent(has("event") ? bag["event"] : name);
      }
      const key = typeof name === "string" && name ? name : "event";
      return __normalizeEvent(has(key) ? bag[key] : def);
    },
  };
}

globalThis.__flowFnCache = Object.create(null);
globalThis.__wrapHandle = function(kind, id) {
  switch (kind) {
    case "build": return new Build(id);
    case "grid": return new Grid(id);
    case "field": return new Field(id);
    case "material": return new Material(id);
    case "palette": return new Palette(id);
    case "sim": return new Sim(id);
    case "animation": return new BuildAnimation(id);
    default: return null;
  }
};
globalThis.__makeImage = function(w, h, data) {
  return new Image(w, h, data);
};
