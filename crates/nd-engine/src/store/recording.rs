use std::collections::BTreeSet;

use nd_types::{AccountId, MarketId, VaultId};

use super::mem::MemStore;
use super::{Store, keys};
use crate::records::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DirtyKey {
    Globals,
    Market(MarketId),
    Ledger(AccountId),
    Activity(AccountId),
    Vault(VaultId),
    Holder(VaultId, AccountId),
    Book(BookKey),
    Adl(AdlKey),
    Sched(SchedKey),
    Ext(u16),
}

pub struct KeyBuf {
    bytes: [u8; 24],
    len: usize,
}

impl KeyBuf {
    #[inline]
    fn from_slice(s: &[u8]) -> Self {
        let mut bytes = [0u8; 24];
        bytes[..s.len()].copy_from_slice(s);
        Self { bytes, len: s.len() }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl DirtyKey {
    pub fn tree_key_buf(&self) -> KeyBuf {
        match self {
            DirtyKey::Globals => KeyBuf::from_slice(&keys::globals()),
            DirtyKey::Market(m) => KeyBuf::from_slice(&keys::market(*m)),
            DirtyKey::Ledger(a) => KeyBuf::from_slice(&keys::ledger(*a)),
            DirtyKey::Activity(a) => KeyBuf::from_slice(&keys::activity(*a)),
            DirtyKey::Vault(v) => KeyBuf::from_slice(&keys::vault(*v)),
            DirtyKey::Holder(v, a) => KeyBuf::from_slice(&keys::holder(*v, *a)),
            DirtyKey::Book(k) => KeyBuf::from_slice(&keys::book(k)),
            DirtyKey::Adl(k) => KeyBuf::from_slice(&keys::adl(k)),
            DirtyKey::Sched(k) => KeyBuf::from_slice(&keys::sched(k)),
            DirtyKey::Ext(k) => KeyBuf::from_slice(&keys::ext(*k)),
        }
    }

    pub fn tree_key(&self) -> Vec<u8> {
        self.tree_key_buf().as_slice().to_vec()
    }
}

#[derive(Default)]
pub struct Recording {
    pub inner: MemStore,
    dirty: BTreeSet<DirtyKey>,
}

impl Recording {
    pub fn new(inner: MemStore) -> Self {
        Self {
            inner,
            dirty: BTreeSet::new(),
        }
    }

    pub fn take_dirty(&mut self) -> BTreeSet<DirtyKey> {
        std::mem::take(&mut self.dirty)
    }

    pub fn apply_to(&mut self, tree: &mut nd_tree::Tree) {
        for k in self.take_dirty() {
            let key = k.tree_key_buf();
            match self.inner.encoded(&k) {
                Some(v) => tree.insert(key.as_slice(), &v).expect("full tree"),
                None => {
                    tree.remove(key.as_slice()).expect("full tree");
                }
            }
        }
    }
}

impl Store for Recording {
    fn empty() -> Self {
        Self::default()
    }
    fn globals(&mut self) -> &Globals {
        self.inner.globals()
    }
    fn globals_mut(&mut self) -> &mut Globals {
        self.dirty.insert(DirtyKey::Globals);
        self.inner.globals_mut()
    }
    fn ledger(&mut self, a: AccountId) -> Option<&Ledger> {
        self.inner.ledger(a)
    }
    fn ledger_mut(&mut self, a: AccountId) -> Option<&mut Ledger> {
        self.dirty.insert(DirtyKey::Ledger(a));
        self.inner.ledger_mut(a)
    }
    fn activity(&mut self, a: AccountId) -> Option<&Activity> {
        self.inner.activity(a)
    }
    fn activity_mut(&mut self, a: AccountId) -> Option<&mut Activity> {
        self.dirty.insert(DirtyKey::Activity(a));
        self.inner.activity_mut(a)
    }
    fn create_account(&mut self, a: AccountId, ledger: Ledger, activity: Activity) {
        self.dirty.insert(DirtyKey::Ledger(a));
        self.dirty.insert(DirtyKey::Activity(a));
        self.inner.create_account(a, ledger, activity)
    }
    fn market(&mut self, m: MarketId) -> Option<&Market> {
        self.inner.market(m)
    }
    fn market_mut(&mut self, m: MarketId) -> Option<&mut Market> {
        self.dirty.insert(DirtyKey::Market(m));
        self.inner.market_mut(m)
    }
    fn put_market(&mut self, m: MarketId, market: Market) {
        self.dirty.insert(DirtyKey::Market(m));
        self.inner.put_market(m, market)
    }
    fn vault(&mut self, v: VaultId) -> Option<&VaultRecord> {
        self.inner.vault(v)
    }
    fn vault_mut(&mut self, v: VaultId) -> Option<&mut VaultRecord> {
        self.dirty.insert(DirtyKey::Vault(v));
        self.inner.vault_mut(v)
    }
    fn put_vault(&mut self, v: VaultId, vault: VaultRecord) {
        self.dirty.insert(DirtyKey::Vault(v));
        self.inner.put_vault(v, vault)
    }
    fn holder(&mut self, v: VaultId, a: AccountId) -> Option<&HolderRecord> {
        self.inner.holder(v, a)
    }
    fn holder_mut(&mut self, v: VaultId, a: AccountId) -> Option<&mut HolderRecord> {
        self.dirty.insert(DirtyKey::Holder(v, a));
        self.inner.holder_mut(v, a)
    }
    fn put_holder(&mut self, v: VaultId, a: AccountId, holder: HolderRecord) {
        self.dirty.insert(DirtyKey::Holder(v, a));
        self.inner.put_holder(v, a, holder)
    }
    fn book_first(&mut self, market: MarketId, book: BookSide) -> Option<(BookKey, RestingOrder)> {
        self.inner.book_first(market, book)
    }
    fn book_next(&mut self, after: &BookKey) -> Option<(BookKey, RestingOrder)> {
        self.inner.book_next(after)
    }
    fn book_get(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.inner.book_get(k)
    }
    fn book_put(&mut self, k: BookKey, o: RestingOrder) {
        self.dirty.insert(DirtyKey::Book(k));
        self.inner.book_put(k, o)
    }
    fn book_remove(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.dirty.insert(DirtyKey::Book(*k));
        self.inner.book_remove(k)
    }
    fn adl_first(&mut self, market: MarketId, is_long: bool) -> Option<(AdlKey, AdlEntry)> {
        self.inner.adl_first(market, is_long)
    }
    fn adl_next(&mut self, after: &AdlKey) -> Option<(AdlKey, AdlEntry)> {
        self.inner.adl_next(after)
    }
    fn adl_put(&mut self, k: AdlKey, e: AdlEntry) {
        self.dirty.insert(DirtyKey::Adl(k));
        self.inner.adl_put(k, e)
    }
    fn adl_remove(&mut self, k: &AdlKey) -> Option<AdlEntry> {
        self.dirty.insert(DirtyKey::Adl(*k));
        self.inner.adl_remove(k)
    }
    fn ext(&mut self, k: u16) -> Option<Vec<u8>> {
        self.inner.ext(k)
    }
    fn put_ext(&mut self, k: u16, v: Vec<u8>) {
        self.dirty.insert(DirtyKey::Ext(k));
        self.inner.put_ext(k, v)
    }
    fn sched_first(&mut self) -> Option<(SchedKey, Scheduled)> {
        self.inner.sched_first()
    }
    fn sched_put(&mut self, k: SchedKey, v: Scheduled) {
        self.dirty.insert(DirtyKey::Sched(k));
        self.inner.sched_put(k, v)
    }
    fn sched_remove(&mut self, k: &SchedKey) -> Option<Scheduled> {
        self.dirty.insert(DirtyKey::Sched(*k));
        self.inner.sched_remove(k)
    }
}
