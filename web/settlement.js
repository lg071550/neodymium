export function coveringBatch(batches, seq) {
  let lo = 0, hi = batches.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (batches[mid].last_seq < seq) lo = mid + 1;
    else hi = mid;
  }
  const batch = batches[lo];
  return batch && batch.first_seq <= seq && seq <= batch.last_seq ? batch : null;
}

export function reportStatus(batch) {
  if (!Number.isSafeInteger(batch?.batch) || batch.batch <= 0) return "seq";
  return batch.l1 === true ? "final" : "proven";
}
