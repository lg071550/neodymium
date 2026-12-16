import assert from "node:assert/strict";
import { microUnits, preview } from "../pool-preview.js";

const v = { total_exact: "0", virtual_shares: "1000000", virtual_assets: "1000000",
  deposit_nav: "0", redeem_nav: "0", redeemable: "0", tick: 101, marks_fresh: true,
  lockup_ms: 80, redeem_epoch_ms: 60 };
assert.equal(microUnits("1.000001"), 1000001);
assert.equal(microUnits("1,000.5000009"), 1000500000);
assert.equal(microUnits("1e2"), 0);
const first = preview(v, 1000000);
assert.equal(first.minted, 1000000n);
assert.equal(first.roundTrip, 500000n);
assert.equal(first.unlock, 190);
const funded = { ...v, total_exact: "2000000", redeem_nav: "2000000", deposit_nav: "2000000",
  redeemable: "1000000", instant_exit_fee_bps: 10 };
const instant = preview(funded, 1500000);
assert.equal(instant.payout, 999000n);
assert.equal(instant.fee, 1000n);
assert.equal(preview({...funded, instant_exit_fee_bps: 0}, 1500000).payout, 1000000n);
const queued = preview({...funded, redeemable: "998999"}, 1500000);
assert.equal(queued.instant, false);
assert.equal(queued.payout, 1000000n);
assert.equal(queued.eligible, 180);
assert.equal(preview({...funded, marks_fresh: false}, 1), null);
assert.equal(preview({...funded, total_exact:"9007199254740993"},3000000).minted,9007199255740993n);
