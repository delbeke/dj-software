// The run on the host, as a dialog follows it. Closing the dialog does not stop
// the run. Opening it again shows it.

import { cancelStick, stickRun } from "./client";
import type { StickRun } from "./sticks";

export function why(failure: unknown): string {
  return failure instanceof Error ? failure.message : "The host did not answer.";
}

/** Over the bar. The run can be another one than the dialog was opened for. */
export function runTitle(run: StickRun): string {
  if (!run.what) return run.export ? "Exporting…" : "Importing…";
  return run.export ? `Exporting “${run.what}” to ${run.drive}` : `Importing “${run.what}” from ${run.drive}`;
}

export class Follow {
  run = $state<StickRun | null>(null);
  error = $state("");
  #open = true;

  close() {
    this.#open = false;
  }

  /** Go on with a run that was left alone. `false` when there is none. */
  async resume(): Promise<boolean> {
    try {
      const current = await stickRun();
      if (!current.running) return false;
      this.run = current;
    } catch {
      // What the dialog asks next says what is wrong.
      return false;
    }
    await this.#wait();
    return true;
  }

  async start(ask: () => Promise<unknown>) {
    this.error = "";
    try {
      await ask();
      this.run = await stickRun();
    } catch (failure) {
      this.error = why(failure);
    }
    if (this.run) await this.#wait();
  }

  async stop() {
    try {
      await cancelStick();
    } catch (failure) {
      this.error = why(failure);
    }
  }

  async #wait() {
    while (this.#open && this.run?.running) {
      await new Promise((wait) => setTimeout(wait, 400));
      try {
        this.run = await stickRun();
        this.error = "";
      } catch (failure) {
        this.error = why(failure);
      }
    }
  }

  /** The run that ended, when the dialog is still there to show it. */
  get ended(): StickRun | null {
    return this.#open && this.run && !this.run.running ? this.run : null;
  }
}
