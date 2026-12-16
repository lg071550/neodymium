pub mod keys;
pub mod mem;
pub mod recording;
pub mod tree;

use nd_types::{AccountId, MarketId, VaultId};

use crate::records::*;

pub trait Store {
    fn empty() -> Self;

    fn globals(&mut self) -> &Globals;
    fn globals_mut(&mut self) -> &mut Globals;

    fn ledger(&mut self, a: AccountId) -> Option<&Ledger>;
    fn ledger_mut(&mut self, a: AccountId) -> Option<&mut Ledger>;
    fn activity(&mut self, a: AccountId) -> Option<&Activity>;
    fn activity_mut(&mut self, a: AccountId) -> Option<&mut Activity>;
    fn create_account(&mut self, a: AccountId, ledger: Ledger, activity: Activity);

    fn market(&mut self, m: MarketId) -> Option<&Market>;
    fn market_mut(&mut self, m: MarketId) -> Option<&mut Market>;
    fn put_market(&mut self, m: MarketId, market: Market);

    fn vault(&mut self, v: VaultId) -> Option<&VaultRecord>;
    fn vault_mut(&mut self, v: VaultId) -> Option<&mut VaultRecord>;
    fn put_vault(&mut self, v: VaultId, vault: VaultRecord);

    fn holder(&mut self, v: VaultId, a: AccountId) -> Option<&HolderRecord>;
    fn holder_mut(&mut self, v: VaultId, a: AccountId) -> Option<&mut HolderRecord>;
    fn put_holder(&mut self, v: VaultId, a: AccountId, holder: HolderRecord);

    fn book_first(&mut self, market: MarketId, book: BookSide) -> Option<(BookKey, RestingOrder)>;
    fn book_next(&mut self, after: &BookKey) -> Option<(BookKey, RestingOrder)>;
    fn book_get(&mut self, k: &BookKey) -> Option<RestingOrder>;
    fn book_put(&mut self, k: BookKey, o: RestingOrder);
    fn book_remove(&mut self, k: &BookKey) -> Option<RestingOrder>;

    fn adl_first(&mut self, market: MarketId, is_long: bool) -> Option<(AdlKey, AdlEntry)>;
    fn adl_next(&mut self, after: &AdlKey) -> Option<(AdlKey, AdlEntry)>;
    fn adl_put(&mut self, k: AdlKey, e: AdlEntry);
    fn adl_remove(&mut self, k: &AdlKey) -> Option<AdlEntry>;

    fn ext(&mut self, k: u16) -> Option<Vec<u8>>;
    fn put_ext(&mut self, k: u16, v: Vec<u8>);

    fn sched_first(&mut self) -> Option<(SchedKey, Scheduled)>;
    fn sched_put(&mut self, k: SchedKey, v: Scheduled);
    fn sched_remove(&mut self, k: &SchedKey) -> Option<Scheduled>;
}
