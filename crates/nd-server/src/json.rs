use nd_types::*;
use serde_json::{Value, json};

fn side(s: Side) -> &'static str {
    match s {
        Side::Bid => "buy",
        Side::Ask => "sell",
    }
}

fn variant(debug: &str) -> String {
    debug.split([' ', '{', '(']).next().unwrap_or("").to_string()
}

pub fn event(rec: &EventRecord) -> Value {
    let e = &rec.event;
    let mut v = match *e {
        Event::Fill {
            market,
            maker_order,
            taker_order,
            maker_account,
            taker_account,
            taker_side,
            price,
            qty,
            rpi,
        } => json!({
            "type": "Fill", "market": market, "maker_order": maker_order, "taker_order": taker_order,
            "maker_account": maker_account, "taker_account": taker_account, "taker_side": side(taker_side),
            "price": price, "qty": qty, "rpi": rpi,
        }),
        Event::OrderAccepted {
            order_id,
            account,
            market,
            side: s,
            price,
            qty,
            ..
        } => json!({
            "type": "OrderAccepted", "order_id": order_id, "account": account, "market": market,
            "side": side(s), "price": price, "qty": qty,
        }),
        Event::OrderRested { order_id, remaining } => {
            json!({ "type": "OrderRested", "order_id": order_id, "remaining": remaining })
        }
        Event::OrderCancelled {
            order_id,
            account,
            market,
            remaining,
            reason,
        } => json!({
            "type": "OrderCancelled", "order_id": order_id, "account": account, "market": market,
            "remaining": remaining, "reason": format!("{reason:?}"),
        }),
        Event::MarkUpdated { market, index, mark } => {
            json!({ "type": "MarkUpdated", "market": market, "index_price": index, "mark": mark })
        }
        Event::TxRejected { reason } | Event::ActionRejected { reason } => {
            json!({ "type": variant(&format!("{e:?}")), "reason": format!("{reason:?}") })
        }
        Event::OrderRejected {
            order_id,
            account,
            reason,
        } => {
            json!({ "type": "OrderRejected", "order_id": order_id, "account": account, "reason": format!("{reason:?}") })
        }
        Event::LiquidationEnded {
            account,
            closed_notional,
            penalty,
            bad_debt,
        } => json!({
            "type": "LiquidationEnded", "account": account, "closed_notional": closed_notional, "penalty": penalty, "bad_debt": bad_debt,
        }),
        Event::Withdrawal { account, owner, amount } => {
            json!({ "type": "Withdrawal", "account": account, "owner": hex::encode(owner), "amount": amount })
        }
        Event::AccountCreated { account, .. } => json!({ "type": "AccountCreated", "account": account }),
        Event::FundingAccrued {
            market,
            rate_ppm_hour,
            index,
        } => json!({
            "type": "FundingAccrued", "market": market, "rate_ppm_hour": rate_ppm_hour, "funding_index": index.to_string(),
        }),
        Event::FundingSettled {
            account,
            market,
            amount,
        } => json!({ "type": "FundingSettled", "account": account, "market": market, "amount": amount }),
        Event::TriggerPlaced {
            order_id,
            account,
            market,
            trigger_price,
            above,
        } => json!({
            "type": "TriggerPlaced", "order_id": order_id, "account": account, "market": market, "trigger_price": trigger_price, "above": above,
        }),
        Event::TriggerCancelled {
            order_id,
            account,
            market,
        } => json!({ "type": "TriggerCancelled", "order_id": order_id, "account": account, "market": market }),
        Event::TriggerFired {
            order_id,
            account,
            market,
            mark,
            effective_tick,
        } => json!({
            "type": "TriggerFired", "order_id": order_id, "account": account, "market": market, "mark": mark, "effective_tick": effective_tick,
        }),
        Event::PoolDeposited {
            account,
            amount,
            shares,
            nav,
            total_shares,
            unlock,
        } => json!({
            "type": "PoolDeposited", "account": account, "amount": amount, "shares": shares, "nav": nav.to_string(), "total_shares": total_shares, "unlock": unlock,
        }),
        Event::PoolRedeemed {
            account,
            shares,
            amount,
            nav,
            total_shares,
        } => json!({
            "type": "PoolRedeemed", "account": account, "shares": shares, "amount": amount, "nav": nav.to_string(), "total_shares": total_shares,
        }),
        Event::VaultCreated {
            vault,
            operator,
            trading_account,
            name,
        } => json!({
            "type": "VaultCreated", "vault": vault, "operator": operator, "trading_account": trading_account,
            "name": String::from_utf8_lossy(&name).trim_end_matches('\0'),
        }),
        Event::VaultDeposited {
            vault,
            account,
            amount,
            shares,
            nav,
            total_shares,
            tranche_unlock,
        } => json!({
            "type": "VaultDeposited", "vault": vault, "account": account, "amount": amount, "shares": shares,
            "nav": nav.to_string(), "total_shares": total_shares, "tranche_unlock": tranche_unlock,
        }),
        Event::VaultRedeemRequested {
            vault,
            account,
            request,
            shares,
            eligible_tick,
        } => json!({
            "type": "VaultRedeemRequested", "vault": vault, "account": account, "request": request, "shares": shares, "eligible_tick": eligible_tick,
        }),
        Event::VaultRedeemCancelled {
            vault,
            account,
            request,
            shares,
        } => json!({
            "type": "VaultRedeemCancelled", "vault": vault, "account": account, "request": request, "shares": shares,
        }),
        Event::VaultRedeemSettled {
            vault,
            account,
            request,
            shares,
            amount,
            nav,
            partial,
        } => json!({
            "type": "VaultRedeemSettled", "vault": vault, "account": account, "request": request, "shares": shares,
            "amount": amount, "nav": nav.to_string(), "partial": partial,
        }),
        Event::VaultFeeCrystallized {
            vault,
            operator,
            fee_shares,
        } => json!({
            "type": "VaultFeeCrystallized", "vault": vault, "operator": operator, "fee_shares": fee_shares,
        }),
        Event::VaultUnwind { vault, on, u_bps } => json!({
            "type": "VaultUnwind", "vault": vault, "on": on, "u_bps": u_bps,
        }),
        Event::VaultRebalanced {
            vault,
            from,
            to,
            amount,
        } => json!({
            "type": "VaultRebalanced", "vault": vault, "from": from, "to": to, "amount": amount,
        }),
        Event::InsuranceDraw { account, amount } => {
            json!({ "type": "InsuranceDraw", "account": account, "amount": amount })
        }
        Event::InsuranceFunded { amount, balance } => {
            json!({ "type": "InsuranceFunded", "amount": amount, "balance": balance })
        }
        Event::LiquidationStage { account, market, stage } => {
            json!({ "type": "LiquidationStage", "account": account, "market": market, "stage": stage })
        }
        Event::SessionChanged { market, open, anchor } => {
            json!({ "type": "SessionChanged", "market": market, "open": open, "anchor": anchor })
        }
        Event::LossSocialized { account, amount } => {
            json!({ "type": "LossSocialized", "account": account, "amount": amount })
        }
        _ => json!({ "type": variant(&format!("{e:?}")), "detail": format!("{e:?}") }),
    };
    v["seq"] = json!(rec.seq);
    v["index"] = json!(rec.index);
    v
}

pub fn owner(e: &Event) -> Option<AccountId> {
    match *e {
        Event::OrderAccepted { account, .. }
        | Event::OrderCancelled { account, .. }
        | Event::OrderRejected { account, .. }
        | Event::TxAccepted { account, .. }
        | Event::TxParked { account, .. }
        | Event::LadderSet { account, .. }
        | Event::LadderCleared { account, .. }
        | Event::TriggerPlaced { account, .. }
        | Event::TriggerFired { account, .. }
        | Event::TriggerCancelled { account, .. }
        | Event::FundingSettled { account, .. }
        | Event::Withdrawal { account, .. }
        | Event::PoolDeposited { account, .. }
        | Event::PoolRedeemed { account, .. }
        | Event::VaultDeposited { account, .. }
        | Event::VaultRedeemRequested { account, .. }
        | Event::VaultRedeemCancelled { account, .. }
        | Event::VaultRedeemSettled { account, .. }
        | Event::LossSocialized { account, .. } => Some(account),
        _ => None,
    }
}

pub fn is_public(e: &Event) -> bool {
    matches!(
        e,
        Event::Fill { .. }
            | Event::MarkUpdated { .. }
            | Event::FundingAccrued { .. }
            | Event::LiquidationStarted { .. }
            | Event::LiquidationEnded { .. }
            | Event::LiquidationStage { .. }
            | Event::PoolTakeover { .. }
            | Event::AutoDeleveraged { .. }
            | Event::InsuranceDraw { .. }
            | Event::InsuranceFunded { .. }
            | Event::VaultCreated { .. }
            | Event::VaultUnwind { .. }
            | Event::SessionChanged { .. }
    )
}
