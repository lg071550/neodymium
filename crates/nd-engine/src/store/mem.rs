use std::collections::BTreeMap;
use std::ops::Bound;

use borsh::{BorshDeserialize, BorshSerialize};
use nd_types::{AccountId, Hash, MarketId, VaultId};

use super::recording::DirtyKey;
use super::{Store, keys};
use crate::records::*;

#[derive(Clone, Debug, Default, BorshSerialize, BorshDeserialize)]
pub struct MemStore {
    globals: Globals,
    ledgers: BTreeMap<AccountId, Ledger>,
    activities: BTreeMap<AccountId, Activity>,
    markets: BTreeMap<MarketId, Market>,
    vaults: BTreeMap<VaultId, VaultRecord>,
    holders: BTreeMap<(VaultId, AccountId), HolderRecord>,
    book: BTreeMap<BookKey, RestingOrder>,
    adl: BTreeMap<AdlKey, AdlEntry>,
    sched: BTreeMap<SchedKey, Scheduled>,
    ext: BTreeMap<u16, Vec<u8>>,
}

impl MemStore {
    pub fn digest(&self) -> Hash {
        nd_crypto::hash_borsh(b"nd/memstore-digest", self)
    }

    pub fn to_tree(&self) -> nd_tree::Tree {
        let mut t = nd_tree::Tree::new();
        let ins = |t: &mut nd_tree::Tree, k: &[u8], v: Vec<u8>| t.insert(k, &v).expect("full tree");
        ins(&mut t, &keys::globals(), nd_crypto::encode(&self.globals));
        for (&id, m) in &self.markets {
            ins(&mut t, &keys::market(id), nd_crypto::encode(m));
        }
        for (&id, l) in &self.ledgers {
            ins(&mut t, &keys::ledger(id), nd_crypto::encode(l));
        }
        for (&id, a) in &self.activities {
            ins(&mut t, &keys::activity(id), nd_crypto::encode(a));
        }
        for (&id, v) in &self.vaults {
            ins(&mut t, &keys::vault(id), nd_crypto::encode(v));
        }
        for (&(v, a), h) in &self.holders {
            ins(&mut t, &keys::holder(v, a), nd_crypto::encode(h));
        }
        for (k, o) in &self.book {
            ins(&mut t, &keys::book(k), nd_crypto::encode(o));
        }
        for (k, e) in &self.adl {
            ins(&mut t, &keys::adl(k), nd_crypto::encode(e));
        }
        for (k, v) in &self.sched {
            ins(&mut t, &keys::sched(k), nd_crypto::encode(v));
        }
        for (&k, v) in &self.ext {
            ins(&mut t, &keys::ext(k), v.clone());
        }
        t
    }

    pub fn encoded(&self, k: &DirtyKey) -> Option<Vec<u8>> {
        match k {
            DirtyKey::Globals => Some(nd_crypto::encode(&self.globals)),
            DirtyKey::Market(m) => self.markets.get(m).map(nd_crypto::encode),
            DirtyKey::Ledger(a) => self.ledgers.get(a).map(nd_crypto::encode),
            DirtyKey::Activity(a) => self.activities.get(a).map(nd_crypto::encode),
            DirtyKey::Vault(v) => self.vaults.get(v).map(nd_crypto::encode),
            DirtyKey::Holder(v, a) => self.holders.get(&(*v, *a)).map(nd_crypto::encode),
            DirtyKey::Book(b) => self.book.get(b).map(nd_crypto::encode),
            DirtyKey::Adl(a) => self.adl.get(a).map(nd_crypto::encode),
            DirtyKey::Sched(s) => self.sched.get(s).map(nd_crypto::encode),
            DirtyKey::Ext(k) => self.ext.get(k).cloned(),
        }
    }

    pub fn state_root(&self) -> Hash {
        self.to_tree().root_hash()
    }

    pub fn book_len(&self) -> usize {
        self.book.len()
    }

    pub fn sched_len(&self) -> usize {
        self.sched.len()
    }

    pub fn accounts(&self) -> impl Iterator<Item = (AccountId, &Ledger)> {
        self.ledgers.iter().map(|(&id, l)| (id, l))
    }

    pub fn vaults(&self) -> impl Iterator<Item = (VaultId, &VaultRecord)> {
        self.vaults.iter().map(|(&id, v)| (id, v))
    }
}

impl Store for MemStore {
    fn empty() -> Self {
        Self::default()
    }

    fn globals(&mut self) -> &Globals {
        &self.globals
    }

    fn globals_mut(&mut self) -> &mut Globals {
        &mut self.globals
    }

    fn ledger(&mut self, a: AccountId) -> Option<&Ledger> {
        self.ledgers.get(&a)
    }

    fn ledger_mut(&mut self, a: AccountId) -> Option<&mut Ledger> {
        self.ledgers.get_mut(&a)
    }

    fn activity(&mut self, a: AccountId) -> Option<&Activity> {
        self.activities.get(&a)
    }

    fn activity_mut(&mut self, a: AccountId) -> Option<&mut Activity> {
        self.activities.get_mut(&a)
    }

    fn create_account(&mut self, a: AccountId, ledger: Ledger, activity: Activity) {
        self.ledgers.insert(a, ledger);
        self.activities.insert(a, activity);
    }

    fn market(&mut self, m: MarketId) -> Option<&Market> {
        self.markets.get(&m)
    }

    fn market_mut(&mut self, m: MarketId) -> Option<&mut Market> {
        self.markets.get_mut(&m)
    }

    fn put_market(&mut self, m: MarketId, market: Market) {
        self.markets.insert(m, market);
    }

    fn vault(&mut self, v: VaultId) -> Option<&VaultRecord> {
        self.vaults.get(&v)
    }

    fn vault_mut(&mut self, v: VaultId) -> Option<&mut VaultRecord> {
        self.vaults.get_mut(&v)
    }

    fn put_vault(&mut self, v: VaultId, vault: VaultRecord) {
        self.vaults.insert(v, vault);
    }

    fn holder(&mut self, v: VaultId, a: AccountId) -> Option<&HolderRecord> {
        self.holders.get(&(v, a))
    }

    fn holder_mut(&mut self, v: VaultId, a: AccountId) -> Option<&mut HolderRecord> {
        self.holders.get_mut(&(v, a))
    }

    fn put_holder(&mut self, v: VaultId, a: AccountId, holder: HolderRecord) {
        self.holders.insert((v, a), holder);
    }

    fn book_first(&mut self, market: MarketId, book: BookSide) -> Option<(BookKey, RestingOrder)> {
        let lo = BookKey {
            market,
            book,
            price_key: 0,
            priority: 0,
        };
        self.book
            .range(lo..)
            .next()
            .filter(|(k, _)| k.market == market && k.book == book)
            .map(|(k, v)| (*k, *v))
    }

    fn book_next(&mut self, after: &BookKey) -> Option<(BookKey, RestingOrder)> {
        self.book
            .range((Bound::Excluded(*after), Bound::Unbounded))
            .next()
            .filter(|(k, _)| k.market == after.market && k.book == after.book)
            .map(|(k, v)| (*k, *v))
    }

    fn book_get(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.book.get(k).copied()
    }

    fn book_put(&mut self, k: BookKey, o: RestingOrder) {
        self.book.insert(k, o);
    }

    fn book_remove(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.book.remove(k)
    }

    fn adl_first(&mut self, market: MarketId, is_long: bool) -> Option<(AdlKey, AdlEntry)> {
        let lo = AdlKey {
            market,
            is_long,
            rank_price: 0,
            account: 0,
        };
        self.adl
            .range(lo..)
            .next()
            .filter(|(k, _)| k.market == market && k.is_long == is_long)
            .map(|(k, v)| (*k, *v))
    }

    fn adl_next(&mut self, after: &AdlKey) -> Option<(AdlKey, AdlEntry)> {
        self.adl
            .range((Bound::Excluded(*after), Bound::Unbounded))
            .next()
            .filter(|(k, _)| k.market == after.market && k.is_long == after.is_long)
            .map(|(k, v)| (*k, *v))
    }

    fn adl_put(&mut self, k: AdlKey, e: AdlEntry) {
        self.adl.insert(k, e);
    }

    fn adl_remove(&mut self, k: &AdlKey) -> Option<AdlEntry> {
        self.adl.remove(k)
    }

    fn ext(&mut self, k: u16) -> Option<Vec<u8>> {
        self.ext.get(&k).cloned()
    }

    fn put_ext(&mut self, k: u16, v: Vec<u8>) {
        self.ext.insert(k, v);
    }

    fn sched_first(&mut self) -> Option<(SchedKey, Scheduled)> {
        self.sched.first_key_value().map(|(k, v)| (*k, v.clone()))
    }

    fn sched_put(&mut self, k: SchedKey, v: Scheduled) {
        self.sched.insert(k, v);
    }

    fn sched_remove(&mut self, k: &SchedKey) -> Option<Scheduled> {
        self.sched.remove(k)
    }
}
