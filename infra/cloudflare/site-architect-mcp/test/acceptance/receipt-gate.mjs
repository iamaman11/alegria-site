import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";

// Hold only the receipt insert on a disposable database. The native Start and
// the owner's actual transaction still run through their normal entry points.
export async function holdReceiptInsert(service) {
  const child = spawn("psql", ["-XqAt", "-w", "-v", "ON_ERROR_STOP=1", "service=" + service], {
    stdio: ["pipe", "pipe", "inherit"],
  });
  const stopped = once(child, "close");
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  child.stdin.on("error", () => {}); // The process may exit first on a DB error.
  try {
    child.stdin.write(`
      BEGIN;
      SET LOCAL lock_timeout = '5s';
      SET LOCAL idle_in_transaction_session_timeout = '50s';
      LOCK TABLE pipeline.authored_source_receipts_v1 IN SHARE MODE;
      SELECT 'receipt_gate_ready';
    `);
    const marker = await Promise.race([
      lines.next(),
      delay(8000, { value: "timeout" }, { ref: false }),
    ]);
    assert.equal(marker.value, "receipt_gate_ready");
  } catch (error) {
    child.kill();
    await stopped;
    throw error;
  }
  return async () => {
    child.stdin.end("ROLLBACK;\n");
    const [exitCode] = await stopped;
    assert.equal(exitCode, 0, "test receipt gate did not release normally");
  };
}
