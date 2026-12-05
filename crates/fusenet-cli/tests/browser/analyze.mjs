// Turns a Chrome trace (the events DevTools records) into the numbers HP18's frame test reads:
// how long the main thread's tasks last, and how long one update takes.
const median = (xs) => {
  if (!xs.length) return null;
  const sorted = [...xs].sort((a, b) => a - b);
  return sorted[sorted.length >> 1];
};

export function analyze(events, { skipUs = 1_000_000, windowUs = 30_000_000 } = {}) {
  const mains = events.filter((e) => e.name === 'thread_name' && e.args?.name === 'CrRendererMain');
  const runs = (m) => events.filter((e) => e.name === 'RunTask' && e.ph === 'X' && e.pid === m.pid && e.tid === m.tid).length;
  const main = mains.sort((a, b) => runs(b) - runs(a))[0];
  if (!main) throw new Error('no renderer main thread in the trace');
  const first = events.reduce((m, e) => (e.ts > 0 && e.ts < m ? e.ts : m), Infinity);
  const from = first + skipUs;
  const to = from + windowUs;

  // A frame is over budget when one main-thread task lasts more than 16.7 ms.
  const tasks = events
    .filter((e) => e.name === 'RunTask' && e.ph === 'X' && e.pid === main.pid && e.tid === main.tid && e.ts >= from && e.ts < to)
    .map((e) => ({ ts: e.ts, ms: e.dur / 1000 }))
    .sort((a, b) => a.ts - b.ts);

  // One update is the tasks within 250 ms of each other, summed.
  const clusters = [];
  for (const task of tasks.filter((t) => t.ms > 1)) {
    const last = clusters[clusters.length - 1];
    if (last && task.ts - last.end < 250_000) {
      last.ms += task.ms;
      last.end = task.ts + task.ms * 1000;
    } else {
      clusters.push({ ms: task.ms, end: task.ts + task.ms * 1000 });
    }
  }
  const busy = tasks.reduce((sum, t) => sum + t.ms, 0);
  const max = (xs) => (xs.length ? Math.max(...xs) : 0);

  // What a task over the budget spent its time on: the longest events inside it, by name. A task
  // that is mostly a V8 garbage collection is the browser's housekeeping, which a page of this
  // many elements pays whatever it does; it is told apart, and counted apart.
  const onMain = events.filter((e) => e.ph === 'X' && e.pid === main.pid && e.tid === main.tid && e.name !== 'RunTask');
  const over = tasks.filter((t) => t.ms > 16.7).map((t) => {
    const inside = onMain.filter((e) => e.ts >= t.ts && e.ts < t.ts + t.ms * 1000);
    const byName = new Map();
    for (const e of inside) byName.set(e.name, (byName.get(e.name) ?? 0) + e.dur / 1000);
    const top = [...byName.entries()].sort((a, b) => b[1] - a[1]).slice(0, 4).map(([name, ms]) => `${name} ${ms.toFixed(1)}`);
    const gcMs = (byName.get('MajorGC') ?? 0) + (byName.get('MinorGC') ?? 0);
    return { atSeconds: (t.ts - from) / 1e6, ms: t.ms, garbageCollection: gcMs >= 0.6 * t.ms, top };
  });
  const long = over.slice(0, 5);
  return {
    long,
    overBudget: over.filter((t) => !t.garbageCollection).length,
    overBudgetGarbageCollection: over.filter((t) => t.garbageCollection).length,
    windowSeconds: windowUs / 1e6,
    tasks: {
      n: tasks.length,
      maxMs: max(tasks.map((t) => t.ms)),
      over16_7: tasks.filter((t) => t.ms > 16.7).length,
      busyPercent: (busy / (windowUs / 1000)) * 100,
    },
    perUpdate: { n: clusters.length, medianMs: median(clusters.map((c) => c.ms)), maxMs: max(clusters.map((c) => c.ms)) },
  };
}
