export function microUnits(input) {
  const raw = String(input).trim().replaceAll(",", "");
  if (!/^(?:\d+\.?\d*|\.\d+)$/.test(raw)) return 0;
  const [whole, fraction = ""] = raw.split(".");
  const value = Number((whole || "0") + fraction.padEnd(6, "0").slice(0, 6));
  return Number.isSafeInteger(value) ? value : 0;
}

export function preview(v, units) {
  if (v?.total_exact == null || v.virtual_shares == null || v.virtual_assets == null ||
      v.deposit_nav == null || v.redeem_nav == null || !v.marks_fresh) return null;
  const amount = BigInt(units);
  const supply = BigInt(v.total_exact) + BigInt(v.virtual_shares);
  const mintBasis = BigInt(v.deposit_nav) + BigInt(v.virtual_assets);
  const exitBasis = BigInt(v.redeem_nav);
  if (supply <= 0n || mintBasis <= 0n || exitBasis < 0n) return null;
  const minted = amount * supply / mintBasis;
  const roundTrip = minted * (exitBasis + amount) / (supply + minted);
  const fee = BigInt(v.instant_exit_fee_bps ?? 0);
  const afterFee = exitBasis * (10000n - fee) / 10000n;
  const immediate = amount * afterFee / supply;
  const queuedValue = amount * exitBasis / supply;
  const instant = !v.unwind && !v.redemption_queue?.length && immediate <= BigInt(v.redeemable ?? 0);
  const lock = Number(v.params?.lockup_ms ?? v.lockup_ms);
  const bucket = Math.max(1, Math.floor(lock / 8));
  const epoch = Number(v.redeem_epoch_ms ?? 0);
  return {
    minted, roundTrip, instant, payout: instant ? immediate : queuedValue,
    fee: instant ? queuedValue - immediate : 0n,
    unlock: lock ? Math.ceil((v.tick + lock) / bucket) * bucket : v.tick,
    eligible: epoch ? Math.ceil((v.tick + epoch) / epoch) * epoch : v.tick,
  };
}
