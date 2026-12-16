use std::collections::BTreeMap;

use borsh::{BorshDeserialize, BorshSerialize};
use nd_tree::{Hash, PrunedTree, Tree};
use nd_types::{AccountId, MarketId, VaultId};

use super::{Store, keys};
use crate::records::*;

const PRUNED: &str = "state access outside the witness";

struct Cached<T> {
    value: T,
    original: Option<Vec<u8>>,
}

pub struct TreeStore {
    pub tree: Tree,
    globals: Option<Cached<Globals>>,
    ledgers: BTreeMap<AccountId, Option<Cached<Ledger>>>,
    activities: BTreeMap<AccountId, Option<Cached<Activity>>>,
    markets: BTreeMap<MarketId, Option<Cached<Market>>>,
    vaults: BTreeMap<VaultId, Option<Cached<VaultRecord>>>,
    holders: BTreeMap<(VaultId, AccountId), Option<Cached<HolderRecord>>>,
}

fn decode<T: BorshDeserialize>(b: &[u8]) -> T {
    borsh::from_slice(b).expect("state record decodes")
}

fn load<T: BorshDeserialize>(tree: &mut Tree, key: &[u8]) -> Option<Cached<T>> {
    tree.get(key).expect(PRUNED).map(|b| Cached {
        value: decode(&b),
        original: Some(b),
    })
}

fn flush<T: BorshSerialize>(tree: &mut Tree, key: &[u8], c: &mut Cached<T>) {
    let bytes = nd_crypto::encode(&c.value);
    if c.original.as_deref() != Some(&bytes[..]) {
        tree.insert(key, &bytes).expect(PRUNED);
        c.original = Some(bytes);
    }
}

impl TreeStore {
    pub fn from_tree(tree: Tree) -> Self {
        Self {
            tree,
            globals: None,
            ledgers: BTreeMap::new(),
            activities: BTreeMap::new(),
            markets: BTreeMap::new(),
            vaults: BTreeMap::new(),
            holders: BTreeMap::new(),
        }
    }

    pub fn from_witness(w: &PrunedTree) -> Result<Self, &'static str> {
        Ok(Self::from_tree(Tree::from_pruned(w)?))
    }

    pub fn commit(&mut self) -> Hash {
        if let Some(g) = &mut self.globals {
            flush(&mut self.tree, &keys::globals(), g);
        }
        for (m, c) in self.markets.iter_mut() {
            if let Some(c) = c {
                flush(&mut self.tree, &keys::market(*m), c);
            }
        }
        for (a, c) in self.ledgers.iter_mut() {
            if let Some(c) = c {
                flush(&mut self.tree, &keys::ledger(*a), c);
            }
        }
        for (a, c) in self.activities.iter_mut() {
            if let Some(c) = c {
                flush(&mut self.tree, &keys::activity(*a), c);
            }
        }
        for (v, c) in self.vaults.iter_mut() {
            if let Some(c) = c {
                flush(&mut self.tree, &keys::vault(*v), c);
            }
        }
        for (&(v, a), c) in self.holders.iter_mut() {
            if let Some(c) = c {
                flush(&mut self.tree, &keys::holder(v, a), c);
            }
        }
        self.tree.root_hash()
    }

    pub fn begin_trace(&mut self) -> Hash {
        let root = self.commit();
        self.globals = None;
        self.ledgers.clear();
        self.activities.clear();
        self.markets.clear();
        self.vaults.clear();
        self.holders.clear();
        self.tree.start_trace();

        let _ = self.tree.get(&keys::ext(crate::EXT_RULES)).expect(PRUNED);
        root
    }

    pub fn end_trace(&mut self) -> (Hash, PrunedTree) {
        let root = self.commit();
        (root, self.tree.witness())
    }
}

impl Store for TreeStore {
    fn empty() -> Self {
        Self::from_tree(Tree::new())
    }

    fn globals(&mut self) -> &Globals {
        self.globals_mut()
    }

    fn globals_mut(&mut self) -> &mut Globals {
        let tree = &mut self.tree;
        &mut self
            .globals
            .get_or_insert_with(|| {
                load(tree, &keys::globals()).unwrap_or(Cached {
                    value: Globals::default(),
                    original: None,
                })
            })
            .value
    }

    fn ledger(&mut self, a: AccountId) -> Option<&Ledger> {
        self.ledger_mut(a).map(|l| &*l)
    }

    fn ledger_mut(&mut self, a: AccountId) -> Option<&mut Ledger> {
        let tree = &mut self.tree;
        self.ledgers
            .entry(a)
            .or_insert_with(|| load(tree, &keys::ledger(a)))
            .as_mut()
            .map(|c| &mut c.value)
    }

    fn activity(&mut self, a: AccountId) -> Option<&Activity> {
        self.activity_mut(a).map(|x| &*x)
    }

    fn activity_mut(&mut self, a: AccountId) -> Option<&mut Activity> {
        let tree = &mut self.tree;
        self.activities
            .entry(a)
            .or_insert_with(|| load(tree, &keys::activity(a)))
            .as_mut()
            .map(|c| &mut c.value)
    }

    fn create_account(&mut self, a: AccountId, ledger: Ledger, activity: Activity) {
        let tree = &mut self.tree;
        let l = self.ledgers.entry(a).or_insert_with(|| load(tree, &keys::ledger(a)));
        let orig = l.take().and_then(|c| c.original);
        *l = Some(Cached {
            value: ledger,
            original: orig,
        });
        let act = self
            .activities
            .entry(a)
            .or_insert_with(|| load(tree, &keys::activity(a)));
        let orig = act.take().and_then(|c| c.original);
        *act = Some(Cached {
            value: activity,
            original: orig,
        });
    }

    fn market(&mut self, m: MarketId) -> Option<&Market> {
        let tree = &mut self.tree;
        self.markets
            .entry(m)
            .or_insert_with(|| load(tree, &keys::market(m)))
            .as_ref()
            .map(|c| &c.value)
    }

    fn market_mut(&mut self, m: MarketId) -> Option<&mut Market> {
        let tree = &mut self.tree;
        self.markets
            .entry(m)
            .or_insert_with(|| load(tree, &keys::market(m)))
            .as_mut()
            .map(|c| &mut c.value)
    }

    fn put_market(&mut self, m: MarketId, market: Market) {
        let tree = &mut self.tree;
        let e = self.markets.entry(m).or_insert_with(|| load(tree, &keys::market(m)));
        let orig = e.take().and_then(|c| c.original);
        *e = Some(Cached {
            value: market,
            original: orig,
        });
    }

    fn vault(&mut self, v: VaultId) -> Option<&VaultRecord> {
        let tree = &mut self.tree;
        self.vaults
            .entry(v)
            .or_insert_with(|| load(tree, &keys::vault(v)))
            .as_ref()
            .map(|c| &c.value)
    }

    fn vault_mut(&mut self, v: VaultId) -> Option<&mut VaultRecord> {
        let tree = &mut self.tree;
        self.vaults
            .entry(v)
            .or_insert_with(|| load(tree, &keys::vault(v)))
            .as_mut()
            .map(|c| &mut c.value)
    }

    fn put_vault(&mut self, v: VaultId, vault: VaultRecord) {
        let tree = &mut self.tree;
        let e = self.vaults.entry(v).or_insert_with(|| load(tree, &keys::vault(v)));
        let orig = e.take().and_then(|c| c.original);
        *e = Some(Cached {
            value: vault,
            original: orig,
        });
    }

    fn holder(&mut self, v: VaultId, a: AccountId) -> Option<&HolderRecord> {
        let tree = &mut self.tree;
        self.holders
            .entry((v, a))
            .or_insert_with(|| load(tree, &keys::holder(v, a)))
            .as_ref()
            .map(|c| &c.value)
    }

    fn holder_mut(&mut self, v: VaultId, a: AccountId) -> Option<&mut HolderRecord> {
        let tree = &mut self.tree;
        self.holders
            .entry((v, a))
            .or_insert_with(|| load(tree, &keys::holder(v, a)))
            .as_mut()
            .map(|c| &mut c.value)
    }

    fn put_holder(&mut self, v: VaultId, a: AccountId, holder: HolderRecord) {
        let tree = &mut self.tree;
        let e = self
            .holders
            .entry((v, a))
            .or_insert_with(|| load(tree, &keys::holder(v, a)));
        let orig = e.take().and_then(|c| c.original);
        *e = Some(Cached {
            value: holder,
            original: orig,
        });
    }

    fn book_first(&mut self, market: MarketId, book: BookSide) -> Option<(BookKey, RestingOrder)> {
        self.tree
            .first_with_prefix(&keys::book_prefix(market, book))
            .expect(PRUNED)
            .map(|(k, v)| (keys::book_decode(&k), decode(&v)))
    }

    fn book_next(&mut self, after: &BookKey) -> Option<(BookKey, RestingOrder)> {
        self.tree
            .next_after(&keys::book(after), &keys::book_prefix(after.market, after.book))
            .expect(PRUNED)
            .map(|(k, v)| (keys::book_decode(&k), decode(&v)))
    }

    fn book_get(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.tree.get(&keys::book(k)).expect(PRUNED).map(|v| decode(&v))
    }

    fn book_put(&mut self, k: BookKey, o: RestingOrder) {
        self.tree.insert(&keys::book(&k), &nd_crypto::encode(&o)).expect(PRUNED);
    }

    fn book_remove(&mut self, k: &BookKey) -> Option<RestingOrder> {
        self.tree.remove(&keys::book(k)).expect(PRUNED).map(|v| decode(&v))
    }

    fn adl_first(&mut self, market: MarketId, is_long: bool) -> Option<(AdlKey, AdlEntry)> {
        self.tree
            .first_with_prefix(&keys::adl_prefix(market, is_long))
            .expect(PRUNED)
            .map(|(k, v)| (keys::adl_decode(&k), decode(&v)))
    }

    fn adl_next(&mut self, after: &AdlKey) -> Option<(AdlKey, AdlEntry)> {
        self.tree
            .next_after(&keys::adl(after), &keys::adl_prefix(after.market, after.is_long))
            .expect(PRUNED)
            .map(|(k, v)| (keys::adl_decode(&k), decode(&v)))
    }

    fn adl_put(&mut self, k: AdlKey, e: AdlEntry) {
        self.tree.insert(&keys::adl(&k), &nd_crypto::encode(&e)).expect(PRUNED);
    }

    fn adl_remove(&mut self, k: &AdlKey) -> Option<AdlEntry> {
        self.tree.remove(&keys::adl(k)).expect(PRUNED).map(|v| decode(&v))
    }

    fn ext(&mut self, k: u16) -> Option<Vec<u8>> {
        self.tree.get(&keys::ext(k)).expect(PRUNED)
    }

    fn put_ext(&mut self, k: u16, v: Vec<u8>) {
        self.tree.insert(&keys::ext(k), &v).expect(PRUNED);
    }

    fn sched_first(&mut self) -> Option<(SchedKey, Scheduled)> {
        self.tree
            .first_with_prefix(&keys::sched_prefix())
            .expect(PRUNED)
            .map(|(k, v)| (keys::sched_decode(&k), decode(&v)))
    }

    fn sched_put(&mut self, k: SchedKey, v: Scheduled) {
        self.tree
            .insert(&keys::sched(&k), &nd_crypto::encode(&v))
            .expect(PRUNED);
    }

    fn sched_remove(&mut self, k: &SchedKey) -> Option<Scheduled> {
        self.tree.remove(&keys::sched(k)).expect(PRUNED).map(|v| decode(&v))
    }
}
