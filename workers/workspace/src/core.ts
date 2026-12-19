// Workspace logic: argument validation, the stopped/running state machine, and mapping of
// failures to typed results. Pure over a SandboxPort and a tiny key-value store, so it runs the
// same against FakeSandbox and the real sandbox.

import { SandboxPortError, type SandboxPort } from "./port";
import {
  DEFAULT_SLEEP_AFTER_MS,
  INSTANCE_TYPES,
  MAX_SLEEP_AFTER_MS,
  MIN_SLEEP_AFTER_MS,
  SLEEP_DIRS,
  SLEEP_RETRY_MS,
  START_MODES,
  WAKE_MARKER,
  WAKE_MARKER_ENV,
  type SleepEvent,
  type TouchResponse,
  type WakeResponse,
  type StartMode,
  type BackupHandle,
  type BackupResponse,
  type DeleteBackupResponse,
  type ErrorCode,
  type ExecResponse,
  type InstanceType,
  type PreviewResponse,
  type Result,
  type RestoreBackupResponse,
  type RestoreResponse,
  type SnapshotResponse,
  type StartResponse,
  type StatusResponse,
  type StopResponse,
} from "./types";

export interface KvStore {
  get<T>(key: string): Promise<T | undefined>;
  put<T>(key: string, value: T): Promise<void>;
}

/** The DO's alarm: one pending time, replaced by each call. */
export interface Scheduler {
  setAlarm(at: number): Promise<void>;
}

interface Persisted {
  image: string | null;
  instance: InstanceType | null;
  startedAt: number | null;
  lastSnapshotId: string | null;
  sleepAfterMs?: number;
  lastActivityAt?: number | null;
  /** The backups of the last sleep. While `sleptAt` is set the workspace is asleep. */
  sleepBackups?: BackupHandle[];
  sleptAt?: number | null;
  sleepLog?: SleepEvent[];
}

const KEY = "workspace";
const DEFAULT_INSTANCE: InstanceType = "standard-2";
const EMPTY: Persisted = { image: null, instance: null, startedAt: null, lastSnapshotId: null };
const LOG_LIMIT = 20;

function sleepAfter(v: unknown): number {
  if (v === undefined) return DEFAULT_SLEEP_AFTER_MS;
  if (v === 0) return 0;
  if (typeof v !== "number" || !Number.isInteger(v) || v < MIN_SLEEP_AFTER_MS || v > MAX_SLEEP_AFTER_MS) {
    return bad(`sleepAfterMs must be 0 or an integer from ${MIN_SLEEP_AFTER_MS} to ${MAX_SLEEP_AFTER_MS}`);
  }
  return v;
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

class ArgError extends Error {
  constructor(
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}

const bad = (m: string): never => {
  throw new ArgError("invalid_argument", m);
};
const state = (m: string): never => {
  throw new ArgError("invalid_state", m);
};

function obj(v: unknown, what: string): Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return bad(`${what} must be an object`);
  return v as Record<string, unknown>;
}

function str(v: unknown, what: string, max: number): string {
  if (typeof v !== "string" || v.length === 0) return bad(`${what} must be a non-empty string`);
  if (v.length > max) return bad(`${what} is longer than ${max} characters`);
  if (v.includes("\0")) return bad(`${what} must not contain NUL`);
  return v;
}

function optStr(v: unknown, what: string, max: number): string | undefined {
  return v === undefined ? undefined : str(v, what, max);
}

function absDir(v: unknown, what: string): string {
  const s = str(v, what, 4096);
  if (!s.startsWith("/")) return bad(`${what} must be an absolute path`);
  if (s.split("/").includes("..")) return bad(`${what} must not contain ..`);
  return s;
}

function instance(v: unknown): InstanceType {
  if (v === undefined) return DEFAULT_INSTANCE;
  if (typeof v === "string" && (INSTANCE_TYPES as readonly string[]).includes(v)) {
    return v as InstanceType;
  }
  return bad(`instance must be one of ${INSTANCE_TYPES.join(", ")}`);
}

function mode(v: unknown): StartMode {
  if (v === undefined) return "runner";
  if (typeof v === "string" && (START_MODES as readonly string[]).includes(v)) return v as StartMode;
  return bad(`mode must be one of ${START_MODES.join(", ")}`);
}

function env(v: unknown): Record<string, string> | undefined {
  if (v === undefined) return undefined;
  const o = obj(v, "env");
  const out: Record<string, string> = {};
  for (const [k, val] of Object.entries(o)) {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(k)) return bad(`env key ${JSON.stringify(k)} is invalid`);
    if (typeof val !== "string" || val.includes("\0")) return bad(`env value for ${k} must be a string`);
    out[k] = val;
  }
  return out;
}

function handle(v: unknown): BackupHandle {
  const o = obj(v, "handle");
  const size = o["size"];
  if (typeof size !== "number" || !Number.isFinite(size) || size < 0) return bad("handle.size must be a number");
  const name = optStr(o["name"], "handle.name", 256);
  return {
    id: str(o["id"], "handle.id", 128),
    dir: absDir(o["dir"], "handle.dir"),
    size,
    sha256: str(o["sha256"], "handle.sha256", 128),
    format: str(o["format"], "handle.format", 64),
    ...(name ? { name } : {}),
  };
}

export class WorkspaceCore {
  constructor(
    private readonly port: SandboxPort,
    private readonly store: KvStore,
    private readonly now: () => number = Date.now,
    private readonly scheduler?: Scheduler,
  ) {}

  private idleAt(p: Persisted): number | null {
    if (!this.port.running || !p.sleepAfterMs || p.lastActivityAt == null) return null;
    return p.lastActivityAt + p.sleepAfterMs;
  }

  /** Records activity now and moves the sleep alarm. */
  private async active(p?: Persisted): Promise<Persisted> {
    const cur = p ?? (await this.load());
    const next = { ...cur, lastActivityAt: this.now() };
    await this.save(next);
    const at = this.idleAt(next);
    if (at !== null) await this.scheduler?.setAlarm(at);
    return next;
  }

  private log(p: Persisted, e: SleepEvent): Persisted {
    return { ...p, sleepLog: [...(p.sleepLog ?? []), e].slice(-LOG_LIMIT) };
  }

  private async load(): Promise<Persisted> {
    return (await this.store.get<Persisted>(KEY)) ?? { ...EMPTY };
  }

  private save(p: Persisted): Promise<void> {
    return this.store.put(KEY, p);
  }

  private async guard<T>(fn: () => Promise<T>): Promise<Result<T>> {
    try {
      return { ok: true, value: await fn() };
    } catch (e) {
      if (e instanceof ArgError) return { ok: false, error: { code: e.code, message: e.message } };
      if (e instanceof SandboxPortError) {
        const code: ErrorCode = e.code === "sandbox_error" ? "sandbox_error" : e.code;
        return { ok: false, error: { code, message: e.message } };
      }
      return { ok: false, error: { code: "internal", message: e instanceof Error ? e.message : String(e) } };
    }
  }

  private requireRunning(): void {
    if (!this.port.running) state("workspace is stopped; call start first");
  }

  start(req: unknown): Promise<Result<StartResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const image = str(o["image"], "image", 512);
      const inst = instance(o["instance"]);
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const after = sleepAfter(o["sleepAfterMs"]);
      if (this.port.running) state("workspace is already running");
      const before = await this.load();
      if (before.sleptAt != null) state("workspace is asleep; call wake, or stop to forget the sleep");
      // The env (with the machine credential) goes to the container and nowhere else.
      await this.port.start({ image, instance: inst, mode: m, ...(e ? { env: e } : {}) });
      const p = await this.load();
      await this.active({ ...p, image, instance: inst, startedAt: this.now(), sleepAfterMs: after });
      return { state: "running", image, instance: inst } as const;
    });
  }

  stop(_req?: unknown): Promise<Result<StopResponse>> {
    return this.guard(async () => {
      const wasRunning = this.port.running;
      if (wasRunning) await this.port.stop();
      const p = await this.load();
      // An explicit stop ends a sleep too: the next start is fresh. A stop while asleep keeps
      // the sleep backups (they hold the only copy, until the next sleep replaces them); a stop
      // after a wake deletes them, since the container they were restored into is gone.
      let sleepBackups = p.sleepBackups;
      if (p.sleptAt == null && sleepBackups?.length) {
        for (const h of sleepBackups) await this.port.deleteBackup(h).catch(() => undefined);
        sleepBackups = [];
      }
      await this.save({ ...p, sleepBackups, startedAt: null, sleptAt: null, lastActivityAt: null });
      return { state: "stopped", wasRunning } as const;
    });
  }

  status(_req?: unknown): Promise<Result<StatusResponse>> {
    return this.guard(async () => {
      const p = await this.load();
      const running = this.port.running;
      return {
        state: running ? "running" : "stopped",
        image: p.image,
        instance: p.instance,
        startedAt: running ? p.startedAt : null,
        lastSnapshotId: p.lastSnapshotId,
        asleep: !running && p.sleptAt != null,
        sleptAt: p.sleptAt ?? null,
        idleAt: this.idleAt(p),
        sleepLog: p.sleepLog ?? [],
      } as const;
    });
  }

  snapshot(req: unknown): Promise<Result<SnapshotResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const name = optStr(o["name"], "name", 256);
      this.requireRunning();
      const s = await this.port.snapshot(name);
      const p = await this.load();
      await this.active({ ...p, lastSnapshotId: s.id });
      return s;
    });
  }

  restore(req: unknown): Promise<Result<RestoreResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const id = str(o["id"], "id", 128);
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const p = await this.load();
      await this.port.startFromSnapshot({ id, instance: p.instance ?? DEFAULT_INSTANCE, mode: m, ...(e ? { env: e } : {}) });
      await this.active({ ...p, instance: p.instance ?? DEFAULT_INSTANCE, startedAt: this.now(), sleptAt: null });
      return { state: "running", restoredFrom: id } as const;
    });
  }

  backup(req: unknown): Promise<Result<BackupResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const dir = absDir(o["dir"], "dir");
      const name = optStr(o["name"], "name", 256);
      this.requireRunning();
      await this.active();
      return { handle: await this.port.backup(dir, name) };
    });
  }

  restoreBackup(req: unknown): Promise<Result<RestoreBackupResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const h = handle(o["handle"]);
      const dir = o["dir"] === undefined ? undefined : absDir(o["dir"], "dir");
      this.requireRunning();
      await this.active();
      await this.port.restoreBackup(h, dir);
      return { restored: true, dir: dir ?? h.dir } as const;
    });
  }

  /** Deletes a backup's object in R2. The container need not run; deleting twice is fine. */
  deleteBackup(req: unknown): Promise<Result<DeleteBackupResponse>> {
    return this.guard(async () => {
      const h = handle(obj(req, "request")["handle"]);
      await this.port.deleteBackup(h);
      return { deleted: true, id: h.id } as const;
    });
  }

  exec(req: unknown): Promise<Result<ExecResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const cmd = o["cmd"];
      if (!Array.isArray(cmd) || cmd.length === 0 || cmd.length > 256) return bad("cmd must be a non-empty array of at most 256 strings");
      const argv = cmd.map((c, i) => str(c, `cmd[${i}]`, 65536));
      const e = env(o["env"]);
      const cwd = o["cwd"] === undefined ? undefined : absDir(o["cwd"], "cwd");
      this.requireRunning();
      await this.active();
      return this.port.exec(argv, { ...(e ? { env: e } : {}), ...(cwd ? { cwd } : {}) });
    });
  }

  preview(req: unknown): Promise<Result<PreviewResponse>> {
    return this.guard(async () => {
      const port = obj(req, "request")["port"];
      if (typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) {
        return bad("port must be an integer in 1..65535");
      }
      this.requireRunning();
      await this.active();
      return { port, path: `/preview/${port}/` };
    });
  }

  /** Keeps a running workspace awake (the hub calls it while a turn runs). */
  touch(_req?: unknown): Promise<Result<TouchResponse>> {
    return this.guard(async () => {
      if (!this.port.running) return { state: "stopped", idleAt: null } as const;
      const p = await this.active();
      return { state: "running", idleAt: this.idleAt(p) } as const;
    });
  }

  /**
   * The DO's alarm. Sleeps a running workspace idle past its `sleepAfterMs`: backs up each of
   * SLEEP_DIRS, then stops it. A failed backup leaves it running (never stop without the data)
   * and tries again after SLEEP_RETRY_MS. Otherwise moves the alarm to the next idle time.
   */
  async onAlarm(): Promise<void> {
    let p = await this.load();
    if (!this.port.running || !p.sleepAfterMs || p.sleptAt != null) return;
    const at = this.idleAt(p);
    const now = this.now();
    if (at === null) return;
    if (now < at) {
      await this.scheduler?.setAlarm(at);
      return;
    }
    const backups: BackupHandle[] = [];
    for (const dir of SLEEP_DIRS) {
      const t0 = this.now();
      try {
        backups.push(await this.port.backup(dir, "sleep"));
        p = this.log(p, { event: "backup", at: this.now(), dir, ms: this.now() - t0 });
      } catch (e) {
        p = this.log(p, { event: "sleep_failed", at: this.now(), dir, error: message(e) });
        await this.save(p);
        // Drop the backups this attempt made, then try the whole sleep again later.
        for (const h of backups) await this.port.deleteBackup(h).catch(() => undefined);
        await this.scheduler?.setAlarm(this.now() + SLEEP_RETRY_MS);
        return;
      }
    }
    const t0 = this.now();
    try {
      await this.port.stop();
    } catch (e) {
      p = this.log(p, { event: "sleep_failed", at: this.now(), error: `stop: ${message(e)}` });
      await this.save(p);
      await this.scheduler?.setAlarm(this.now() + SLEEP_RETRY_MS);
      return;
    }
    p = this.log(p, { event: "stop", at: this.now(), ms: this.now() - t0 });
    // The previous sleep's backups are superseded now that these exist.
    for (const h of p.sleepBackups ?? []) await this.port.deleteBackup(h).catch(() => undefined);
    await this.save({ ...p, sleepBackups: backups, sleptAt: this.now(), startedAt: null, lastActivityAt: null });
  }

  /**
   * Wakes a sleeping workspace: starts the same image with `env` (in `runner` mode plus
   * SM_WAKE_MARKER, so the runner waits), restores every sleep backup, then creates the marker.
   * If a restore fails the container is stopped again and the workspace stays asleep.
   */
  wake(req: unknown): Promise<Result<WakeResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      let p = await this.load();
      if (this.port.running) state("workspace is already running");
      if (p.sleptAt == null || p.image === null) state("workspace is not asleep");
      const image = p.image as string;
      const inst = p.instance ?? DEFAULT_INSTANCE;
      const t0 = this.now();
      const mainEnv = m === "runner" ? { ...(e ?? {}), [WAKE_MARKER_ENV]: WAKE_MARKER } : e;
      await this.port.start({ image, instance: inst, mode: m, ...(mainEnv ? { env: mainEnv } : {}) });
      p = this.log(p, { event: "wake_start", at: this.now(), ms: this.now() - t0 });
      const backups = p.sleepBackups ?? [];
      try {
        for (const h of backups) {
          const t1 = this.now();
          await this.port.restoreBackup(h);
          p = this.log(p, { event: "wake_restore", at: this.now(), dir: h.dir, ms: this.now() - t1 });
        }
        if (m === "runner") {
          const r = await this.port.exec(["touch", WAKE_MARKER], {});
          if (r.exitCode !== 0) throw new SandboxPortError("sandbox_error", `touch ${WAKE_MARKER} exited ${r.exitCode}: ${r.stderr.trim()}`);
        }
      } catch (err) {
        p = this.log(p, { event: "sleep_failed", at: this.now(), error: `wake: ${message(err)}` });
        await this.port.stop().catch(() => undefined);
        await this.save(p);
        throw err;
      }
      const wakeMs = this.now() - t0;
      p = this.log(p, { event: "wake_ready", at: this.now(), ms: wakeMs });
      await this.active({ ...p, sleptAt: null, startedAt: this.now() });
      return { state: "running", restored: backups.length, wakeMs } as const;
    });
  }

  /** Proxy for `/preview/<port>/...` requests (the DO's fetch handler). */
  async proxyPreview(port: number, request: Request): Promise<Response> {
    if (!this.port.running) return new Response("workspace is stopped", { status: 409 });
    await this.active();
    try {
      return await this.port.fetchPort(port, request);
    } catch (e) {
      return new Response(e instanceof Error ? e.message : "preview failed", { status: 502 });
    }
  }
}
