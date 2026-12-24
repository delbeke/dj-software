/** The waits between tries, in milliseconds. The last one repeats. */
export const WAITS = [250, 500, 1000, 2000, 4000];

const sleep = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

/**
 * Reads until it works, or until the answer is no longer `wanted`; then it
 * gives null. `failed` hears how many tries in a row went wrong.
 */
export async function keepReading<T>(
  read: () => Promise<T>,
  wanted: () => boolean,
  failed: (tries: number) => void,
  wait: (ms: number) => Promise<void> = sleep,
): Promise<T | null> {
  for (let tries = 1; wanted(); tries += 1) {
    try {
      const value = await read();
      return wanted() ? value : null;
    } catch {
      if (!wanted()) return null;
      failed(tries);
      await wait(WAITS[Math.min(tries, WAITS.length) - 1]);
    }
  }
  return null;
}
