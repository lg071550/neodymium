use crate::{
    model::{Effect, Kind, Regs, SlotWitness},
    solidity::fr_bytes,
    stream::{Absorb, Authorization, Balance},
    *,
};
use ark_ff::PrimeField;
use std::collections::BTreeMap;

pub struct Batch {
    pub slots: Vec<SlotWitness>,
    pub root_in: F,
    pub root_out: F,
    pub regs_in: Regs,
    pub regs_out: Regs,
}
fn validate(slots: &[SlotWitness]) -> Result<(F, F), String> {
    if slots.is_empty() || slots.len() > stream::LOCAL.slots {
        return Err("slot count".into());
    }
    let mut regs = slots[0].regs_before;
    let mut root = None;
    let mut first = None;
    for w in slots {
        if w.leaves.len() != UPDATES || w.kind == Kind::Noop {
            return Err("invalid transition structure".into());
        }
        if w.regs_before != regs {
            return Err("disconnected register history".into());
        }
        regs = w.regs_after;
        for leaf in &w.leaves {
            if leaf.path.len() != LEVELS || leaf.index >= 1u64 << DEPTH {
                return Err("invalid Merkle opening".into());
            }
            let before = stream::path_root(leaf, false);
            if root.is_some_and(|r| r != before) {
                return Err("disconnected state opening".into());
            }
            first.get_or_insert(before);
            root = Some(if leaf.old == leaf.new {
                before
            } else {
                stream::path_root(leaf, true)
            });
        }
    }
    Ok((first.unwrap(), root.unwrap()))
}

pub fn encode_batch(batch: &crate::circuit::BatchCircuit) -> Result<Vec<u8>, String> {
    let slots = &batch.slots;
    if validate(slots)? != (batch.root_in, batch.root_out)
        || slots[0].regs_before != batch.regs_in
        || slots.last().unwrap().regs_after != batch.regs_out
    {
        return Err("stream batch boundary mismatch".into());
    }
    encode_slots(slots)
}

impl Batch {
    pub fn from_slots(slots: Vec<SlotWitness>) -> Result<Self, String> {
        let (root_in, root_out) = validate(&slots)?;
        let first = &slots[0];
        let last = slots.last().unwrap();
        Ok(Self {
            root_in,
            root_out,
            regs_in: first.regs_before,
            regs_out: last.regs_after,
            slots,
        })
    }
    pub fn trace(&self, shape: stream::Shape) -> Result<stream::Trace, String> {
        let mut t = stream::Trace::empty(shape);
        for w in &self.slots {
            t.push(w)?
        }
        Ok(t)
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        encode(&self.slots)
    }
}
pub fn encode(slots: &[SlotWitness]) -> Result<Vec<u8>, String> {
    validate(slots)?;
    encode_slots(slots)
}

fn encode_slots(slots: &[SlotWitness]) -> Result<Vec<u8>, String> {
    let mut data = Encoder::default();
    for w in slots {
        data.slot(w)?
    }
    let mut out = Vec::new();
    out.push(slots.len() as u8);
    out.extend_from_slice(&(data.dictionary.len() as u16).to_be_bytes());
    for v in data.dictionary {
        out.extend_from_slice(&fr_bytes(&v));
    }
    for v in slots[0].regs_before.fields() {
        out.extend_from_slice(&fr_bytes(&v));
    }
    out.extend_from_slice(&fr_bytes(&slots.last().unwrap().regs_after.ops));
    out.append(&mut data.bytes);
    Ok(out)
}
#[derive(Default)]
struct Encoder {
    indices: BTreeMap<F, u16>,
    dictionary: Vec<F>,
    bytes: Vec<u8>,
}
impl Encoder {
    fn field(&mut self, v: F) {
        self.bytes.extend_from_slice(&fr_bytes(&v))
    }
    fn num(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_be_bytes())
    }
    fn small(&mut self, v: u64) {
        self.bytes.push(v.try_into().expect("byte"))
    }
    fn address(&mut self, v: u64) {
        assert!(v < 1 << NS_SHIFT);
        self.bytes.extend_from_slice(&v.to_be_bytes()[5..]);
    }
    fn words(&mut self, fields: &[F]) {
        for f in fields {
            let v = f.into_bigint().0;
            assert_eq!(v[1..], [0; 3]);
            self.num(v[0])
        }
    }
    fn fields(&mut self, fields: &[F]) {
        for &v in fields {
            self.field(v)
        }
    }
    fn market(&mut self, w: &SlotWitness) {
        self.words(&w.mk.fields(f(0))[..5]);
        self.small(
            w.ladders
                .iter()
                .enumerate()
                .fold(0, |bits, (i, x)| bits | ((x.is_some() as u64) << i)),
        );
        for l in w.ladders.iter().flatten() {
            self.words(&l.fields())
        }
    }
    fn insert(&mut self, w: &SlotWitness) {
        self.address(w.slot_a);
        self.address(w.slot_b);
        self.address(w.next_slot);
        if w.slot_b != 0 {
            self.words(&w.ob.fields());
        }
        if w.next_slot != 0 {
            self.words(&w.oc.fields());
        }
    }
    fn action(&mut self, w: &SlotWitness) {
        self.small(u64::from(w.auth) + 2 * u64::from(w.absorb2));
        let mut head = w.regs_before.tx_h;
        if w.auth {
            let auth = Authorization::from_slot(w);
            self.address(w.account);
            self.small(w.key_slot);
            self.small(w.n_actions);
            self.fields(&auth.public[3..]);
            head = auth.public[3];
        }
        let n = match w.effect {
            Effect::None => 0,
            Effect::LadderSet => 8,
            _ => 7,
        };
        for &v in &w.action[..n] {
            self.num(v)
        }
        if w.absorb2 {
            self.field(Absorb::new(head, w.action.map(f), 1).public[2])
        }
        self.field(w.regs_after.tx_h);
        match w.effect {
            Effect::None => {}
            Effect::Post | Effect::AmendMove => {
                self.num(w.order_id);
                self.small(w.book);
                self.insert(w);
            }
            Effect::AmendKeep => {
                self.address(w.slot_a);
                self.words(&w.oa.fields());
            }
            Effect::LadderSet => {
                self.num(w.order_id);
                self.small(w.lad_j as u64);
                self.market(w);
            }
            Effect::Park => {
                self.num(w.order_id);
                self.small(w.retail);
            }
        }
    }
    fn slot(&mut self, w: &SlotWitness) -> Result<(), String> {
        self.bytes.push(8 * w.kind as u8 + w.effect as u8);
        match w.kind {
            Kind::Action => self.action(w),
            Kind::Remove => {
                self.address(w.slot_a);
                self.address(w.slot_b);
                self.words(&w.oa.fields());
                if w.slot_b != 0 {
                    self.words(&w.ob.fields())
                }
            }
            Kind::LadderClear => {
                self.small(w.market);
                self.small(w.lad_j as u64);
                self.market(w);
            }
            Kind::InsertRem => self.insert(w),
            Kind::TakerBegin => {
                self.words(&w.parked.fields());
                self.num(w.exec_limit);
                self.num(w.qty);
            }
            Kind::SysBegin => {
                self.num(w.order_id);
                self.address(w.account);
                self.small(w.book);
                self.num(w.price);
                self.num(w.qty);
            }
            Kind::FillBook | Kind::FillLadder | Kind::TakerEnd => {
                self.small(w.book);
                self.address(w.head);
                if w.head != 0 {
                    self.words(&if w.kind == Kind::FillBook {
                        w.oa.fields()
                    } else {
                        w.oc.fields()
                    })
                }
                self.market(w);
                match w.kind {
                    Kind::FillBook => self.num(w.qty),
                    Kind::FillLadder => {
                        self.num(w.qty);
                        self.small(w.lad_j as u64);
                    }
                    _ => {
                        self.small(w.end_flag);
                        self.small(w.rest.into());
                    }
                }
                self.fields(&Balance::from_slot(w).unwrap().public[3..]);
            }
            Kind::RegAccount => {
                self.address(w.account);
                self.field(w.owner);
            }
            Kind::RegKey => {
                self.address(w.account);
                self.small(w.key_slot);
                self.field(w.pk.0.x);
                self.field(w.pk.0.y);
            }
            Kind::Credit | Kind::Debit => {
                self.address(w.account);
                self.num(w.amount);
                self.fields(&w.acc_old.fields());
            }
            Kind::Transfer | Kind::PosMove => {
                self.address(w.account);
                self.address(w.account2);
                self.field(fi(w.amount_s));
                self.fields(&w.acc_old.fields());
                self.fields(&w.acc2_old.fields());
                if w.kind == Kind::PosMove {
                    self.small(w.market);
                    self.num(w.price);
                    self.field(fi(w.pos_old));
                    self.field(fi(w.pos2_old));
                    self.words(&w.mk.fields(f(0))[..5]);
                    self.field(w.tbl2);
                }
            }
            Kind::OraclePrice => {
                self.small(w.market);
                self.small(w.o_first as u64 + 2 * w.o_apply as u64);
                self.num(w.price);
                self.num(w.o_ts);
                self.small(w.o_n);
                self.num(w.o_mark);
                self.words(&w.mk.fields(f(0))[..5]);
                self.field(stream::table(&w.ladders));
            }
            Kind::OracleEnd => {}
            Kind::DebitCheck => {
                self.address(w.account);
                self.small(1 + w.two as u64);
                self.small(w.market);
                self.field(fi(w.pos_old));
                self.words(&w.mk.fields(f(0))[..5]);
                self.field(stream::table(&w.ladders));
                if w.two {
                    self.small(w.market2);
                    self.field(fi(w.pos2_old));
                    self.words(&w.mk2.fields(f(0))[..5]);
                    self.field(w.tbl2);
                }
            }
            Kind::Inbox => {
                self.small(w.msg_kind);
                self.field(w.owner);
                self.num(w.sub);
                self.num(w.amount);
                self.num(w.arg);
                self.field(w.key_hi);
                self.field(w.key_lo);
                self.small(
                    (w.create as u64)
                        + 2 * (w.addkey as u64)
                        + 4 * (w.revoke as u64)
                        + 8 * (w.rekey as u64)
                        + 16 * (w.refund as u64),
                );
                self.address(w.account);
                self.fields(&w.acc_old.fields());
                self.small(w.key_slot);
                self.num(w.nonce_old);
                self.field(w.pk.0.x);
                self.field(w.pk.0.y);
            }
            Kind::Noop => return Err("padding cannot appear in the stream".into()),
        }
        for leaf in &w.leaves {
            if leaf.index == 0 && leaf.old == leaf.new {
                continue;
            }
            for &s in leaf.path.iter().flatten() {
                let id = if s == f(0) {
                    0
                } else if let Some(i) = self.indices.get(&s) {
                    *i
                } else {
                    let n = (self.dictionary.len() + 1)
                        .try_into()
                        .map_err(|_| "path dictionary overflow")?;
                    self.dictionary.push(s);
                    self.indices.insert(s, n);
                    n
                };
                self.bytes.extend_from_slice(&id.to_be_bytes());
            }
        }
        Ok(())
    }
}
