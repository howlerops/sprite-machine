// CloudflareSandbox over a stand-in Container: which image reference a start passes to the
// runtime, and that a container that fails to start fails the start (it used to answer ok).

import { describe, expect, it } from "vitest";
import type { DirectoryBackupGatewayBinding } from "@cloudflare/sandbox";
import { SandboxPortError } from "../src/port";
import { CloudflareSandbox, resolveImage } from "../src/sandbox";

const D = `sha256:${"ab".repeat(32)}`;
const OTHER = `sha256:${"cd".repeat(32)}`;
const IMAGES = {
  workspace: `registry.cloudflare.com/acct123/sm-workspace-workspacedo@${OTHER}`,
  // As scripts/add-image-digests.sh adds a registered version.
  [`v-${"ab".repeat(32)}`]: `registry.cloudflare.com/acct123/sm-workspace@${D}`,
};

describe("resolveImage", () => {
  it("maps a configured name to its pinned reference", () => {
    expect(resolveImage(IMAGES, "workspace")).toBe(IMAGES.workspace);
  });

  it("maps a registered digest to the image-map reference pinned at it", () => {
    expect(resolveImage(IMAGES, D)).toBe(`registry.cloudflare.com/acct123/sm-workspace@${D}`);
    expect(resolveImage(IMAGES, OTHER)).toBe(IMAGES.workspace);
  });

  it("refuses a digest that is not deployed with the Worker", () => {
    expect(() => resolveImage(IMAGES, `sha256:${"ef".repeat(32)}`)).toThrow(/not deployed with the Workspace Worker/);
  });

  it("passes a full digest-pinned reference through", () => {
    const ref = `registry.cloudflare.com/acct123/sm-workspace@${D}`;
    expect(resolveImage({}, ref)).toBe(ref);
  });

  it.each([
    "2026.12.18-2842901c91ad",
    "registry.cloudflare.com/acct123/sm-workspace:2842901c",
    "docker.io/library/ubuntu@" + D,
    "sha256:ABC",
    "toString",
    "",
  ])("refuses %j with invalid_argument", (image) => {
    try {
      resolveImage(IMAGES, image);
      expect.unreachable();
    } catch (e) {
      expect(e).toBeInstanceOf(SandboxPortError);
      expect((e as SandboxPortError).code).toBe("invalid_argument");
    }
  });
});

/** A Container whose start succeeds or fails the way the runtime reports it: via monitor(). */
class StubContainer {
  running = false;
  started: ContainerStartupOptions | null = null;
  destroyed = 0;
  #monitor: { resolve: () => void; reject: (e: unknown) => void } | null = null;

  constructor(
    readonly outcome: "ok" | "fail" | "exit" | "hang",
    readonly images: Record<string, string> = IMAGES,
  ) {}

  start(opts: ContainerStartupOptions): void {
    this.started = opts;
    this.running = true;
  }

  monitor(): Promise<void> {
    return new Promise((resolve, reject) => {
      this.#monitor = { resolve, reject };
      if (this.outcome === "fail") {
        queueMicrotask(() => {
          this.running = false;
          reject(new Error("Image reference must be digest-pinned"));
        });
      } else if (this.outcome === "exit") {
        queueMicrotask(() => {
          this.running = false;
          resolve();
        });
      }
    });
  }

  exec(): Promise<{ output(): Promise<{ exitCode: number; stdout: Uint8Array; stderr: Uint8Array }> }> {
    // exec waits for startup: it never answers for a container that fails, or one still starting.
    if (this.outcome !== "ok") return new Promise(() => undefined);
    return Promise.resolve({
      output: () => Promise.resolve({ exitCode: 0, stdout: new Uint8Array(), stderr: new Uint8Array() }),
    });
  }

  async destroy(): Promise<void> {
    this.destroyed += 1;
    this.running = false;
    this.#monitor?.resolve();
  }

  async interceptOutboundHttp(): Promise<void> {}
}

function sandbox(c: StubContainer, startWaitMs = 1000): CloudflareSandbox {
  return new CloudflareSandbox({
    container: c as unknown as Container,
    gateway: {} as DirectoryBackupGatewayBinding,
    backupBinding: "BACKUPS",
    backupPrefix: "backups/",
    startWaitMs,
  });
}

describe("CloudflareSandbox.start", () => {
  it("starts the resolved reference and waits until the container runs", async () => {
    const c = new StubContainer("ok");
    await sandbox(c).start({ image: D, instance: "standard-2", mode: "runner" });
    expect(c.started?.image).toBe(`registry.cloudflare.com/acct123/sm-workspace@${D}`);
    expect(c.running).toBe(true);
    expect(c.destroyed).toBe(0);
  });

  it("keeps the `workspace` name working", async () => {
    const c = new StubContainer("ok");
    await sandbox(c).start({ image: "workspace", instance: "standard-2", mode: "idle" });
    expect(c.started?.image).toBe(IMAGES.workspace);
  });

  it("refuses an unresolvable image before starting anything", async () => {
    const c = new StubContainer("ok");
    const e = await sandbox(c)
      .start({ image: "2026.12.18-2842901c91ad", instance: "standard-2", mode: "runner" })
      .catch((x: unknown) => x);
    expect(e).toBeInstanceOf(SandboxPortError);
    expect((e as SandboxPortError).code).toBe("invalid_argument");
    expect(c.started).toBeNull();
  });

  it("fails when the runtime rejects the container after start() returned", async () => {
    const c = new StubContainer("fail");
    const e = await sandbox(c)
      .start({ image: "workspace", instance: "standard-2", mode: "runner" })
      .catch((x: unknown) => x);
    expect(e).toBeInstanceOf(SandboxPortError);
    expect((e as SandboxPortError).code).toBe("sandbox_error");
    expect((e as Error).message).toMatch(/failed to start: Image reference must be digest-pinned/);
  });

  it("fails when the container exits while starting", async () => {
    const c = new StubContainer("exit");
    const e = await sandbox(c)
      .start({ image: "workspace", instance: "standard-2", mode: "runner" })
      .catch((x: unknown) => x);
    expect((e as Error).message).toMatch(/exited while starting/);
  });

  it("fails a snapshot start the same way", async () => {
    const c = new StubContainer("fail");
    const e = await sandbox(c)
      .startFromSnapshot({ id: "snap-1", instance: "standard-2", mode: "idle" })
      .catch((x: unknown) => x);
    expect((e as SandboxPortError).code).toBe("sandbox_error");
  });

  it("counts a start still going after the wait as started", async () => {
    const c = new StubContainer("hang");
    await sandbox(c, 20).start({ image: "workspace", instance: "standard-2", mode: "runner" });
    expect(c.running).toBe(true);
    expect(c.destroyed).toBe(0);
  });
});
