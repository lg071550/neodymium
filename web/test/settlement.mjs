import assert from "node:assert/strict";
import { coveringBatch, reportStatus } from "../settlement.js";

const reports = [
  { batch: 2, first_seq: 5, last_seq: 8, l1: false },
  { batch: 3, first_seq: 9, last_seq: 8, l1: true },
  { batch: 4, first_seq: 9, last_seq: 10, l1: true },
  { batch: 6, first_seq: 14, last_seq: 16, l1: true },
];
for (const seq of [1, 4, 11, 13, 17]) assert.equal(reportStatus(coveringBatch(reports, seq)), "seq");
assert.equal(reportStatus(coveringBatch(reports, 8)), "proven");
assert.equal(coveringBatch(reports, 9).batch, 4);
assert.equal(reportStatus(coveringBatch(reports, 10)), "final");
assert.equal(reportStatus({ batch: null, status: "proving" }), "seq");
