use std::collections::BTreeMap;

use borsh::{BorshDeserialize, BorshSerialize};
use sha2::{Digest, Sha256};

pub type Hash = [u8; 32];
pub type KvPair = (Vec<u8>, Vec<u8>);

pub const EMPTY_ROOT: Hash = [0; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pruned;

pub fn leaf_hash(key: &[u8], value: &[u8]) -> Hash {
    let mut h = Sha256::new();
    h.update([0x00, key.len() as u8]);
    h.update(key);
    h.update(value);
    h.finalize().into()
}

pub fn node_hash(crit: u16, left: &Hash, right: &Hash) -> Hash {
    let mut h = Sha256::new();
    h.update([0x01]);
    h.update(crit.to_be_bytes());
    h.update(left);
    h.update(right);
    h.finalize().into()
}

pub fn bit(key: &[u8], i: u16) -> usize {
    let byte = (i / 8) as usize;
    match key.get(byte) {
        Some(b) => ((b >> (7 - i % 8)) & 1) as usize,
        None => 0,
    }
}

pub fn crit_bit(a: &[u8], b: &[u8]) -> Option<u16> {
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
        if x != 0 {
            return Some((i * 8) as u16 + x.leading_zeros() as u16);
        }
    }
    (a.len() != b.len()).then(|| (n * 8) as u16)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Leaf { key: Vec<u8>, value: Vec<u8> },
    Inner { crit: u16, child: [u32; 2] },
    Stub(Hash),
}

#[derive(Default)]
struct Trace {
    base_len: u32,
    base_root: Option<u32>,
    visited: Vec<bool>,
    originals: BTreeMap<u32, Node>,
}

#[derive(Default)]
pub struct Tree {
    nodes: Vec<Node>,
    hashes: Vec<Option<Hash>>,
    free: Vec<u32>,
    root: Option<u32>,
    trace: Option<Trace>,
}

struct Path {
    inline: [(u32, u16, usize); 64],
    len: usize,
    spill: Vec<(u32, u16, usize)>,
}

impl Path {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [(0, 0, 0); 64],
            len: 0,
            spill: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, item: (u32, u16, usize)) {
        if self.spill.is_empty() && self.len < 64 {
            self.inline[self.len] = item;
            self.len += 1;
        } else {
            if self.spill.is_empty() {
                self.spill.reserve(96);
                self.spill.extend_from_slice(&self.inline[..self.len]);
            }
            self.spill.push(item);
        }
    }

    #[inline]
    fn as_slice(&self) -> &[(u32, u16, usize)] {
        if self.spill.is_empty() {
            &self.inline[..self.len]
        } else {
            &self.spill
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct MembershipProof {
    pub steps: Vec<(u16, Hash)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PrunedTree {
    pub bytes: Vec<u8>,
}

const TAG_STUB: u8 = 0;
const TAG_LEAF: u8 = 1;
const TAG_NODE: u8 = 2;

impl Tree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    fn alloc(&mut self, node: Node) -> u32 {
        if self.trace.is_none()
            && let Some(id) = self.free.pop()
        {
            self.nodes[id as usize] = node;
            self.hashes[id as usize] = None;
            return id;
        }
        self.nodes.push(node);
        self.hashes.push(None);
        (self.nodes.len() - 1) as u32
    }

    fn release(&mut self, id: u32) {
        self.before_change(id);
        self.nodes[id as usize] = Node::Stub([0; 32]);
        self.hashes[id as usize] = None;
        if self.trace.is_none() {
            self.free.push(id);
        }
    }

    fn visit(&mut self, id: u32) {
        if let Some(t) = &mut self.trace
            && id < t.base_len
        {
            t.visited[id as usize] = true;
        }
    }

    fn before_change(&mut self, id: u32) {
        self.visit(id);
        if let Some(t) = &mut self.trace
            && id < t.base_len
            && !t.originals.contains_key(&id)
        {
            t.originals.insert(id, self.nodes[id as usize].clone());
        }
        self.hashes[id as usize] = None;
    }

    fn invalidate(&mut self, path: &[(u32, u16, usize)]) {
        for &(id, _, _) in path {
            self.hashes[id as usize] = None;
        }
    }

    pub fn start_trace(&mut self) {
        self.root_hash();
        let base_len = self.nodes.len() as u32;
        self.trace = Some(Trace {
            base_len,
            base_root: self.root,
            visited: vec![false; base_len as usize],
            originals: BTreeMap::new(),
        });
    }

    pub fn witness(&mut self) -> PrunedTree {
        let trace = self.trace.take().expect("witness() requires start_trace()");
        let mut out = PrunedTree::default();
        if let Some(r) = trace.base_root {
            self.encode_pre(&trace, r, &mut out.bytes);
        }
        out
    }

    fn encode_pre(&self, t: &Trace, id: u32, out: &mut Vec<u8>) {
        if !t.visited[id as usize] {
            out.push(TAG_STUB);
            out.extend_from_slice(&self.hashes[id as usize].expect("unvisited nodes keep their pre-state hash"));
            return;
        }
        let node = t.originals.get(&id).unwrap_or(&self.nodes[id as usize]);
        match node {
            Node::Leaf { key, value } => {
                out.push(TAG_LEAF);
                out.push(key.len() as u8);
                out.extend_from_slice(key);
                out.extend_from_slice(&(value.len() as u32).to_le_bytes());
                out.extend_from_slice(value);
            }
            Node::Inner { crit, child } => {
                out.push(TAG_NODE);
                out.extend_from_slice(&crit.to_be_bytes());
                let child = *child;
                self.encode_pre(t, child[0], out);
                self.encode_pre(t, child[1], out);
            }
            Node::Stub(h) => {
                out.push(TAG_STUB);
                out.extend_from_slice(h);
            }
        }
    }

    pub fn to_pruned(&mut self) -> PrunedTree {
        self.root_hash();
        let mut out = PrunedTree::default();
        if let Some(r) = self.root {
            let t = Trace {
                base_len: self.nodes.len() as u32,
                base_root: None,
                visited: vec![true; self.nodes.len()],
                originals: BTreeMap::new(),
            };
            self.encode_pre(&t, r, &mut out.bytes);
        }
        out
    }

    pub fn from_pruned(p: &PrunedTree) -> Result<Tree, &'static str> {
        let mut t = Tree::new();
        if p.bytes.is_empty() {
            return Ok(t);
        }
        let mut pos = 0usize;
        let root = t.decode(&p.bytes, &mut pos, 0)?;
        if pos != p.bytes.len() {
            return Err("trailing bytes");
        }
        t.root = Some(root);
        Ok(t)
    }

    fn decode(&mut self, b: &[u8], pos: &mut usize, depth: u32) -> Result<u32, &'static str> {
        if depth > 8 * 256 {
            return Err("too deep");
        }
        let take = |pos: &mut usize, n: usize| -> Result<&[u8], &'static str> {
            let s = b.get(*pos..*pos + n).ok_or("truncated")?;
            *pos += n;
            Ok(s)
        };
        let tag = take(pos, 1)?[0];
        match tag {
            TAG_STUB => {
                let h: Hash = take(pos, 32)?.try_into().expect("32 bytes");
                Ok(self.alloc(Node::Stub(h)))
            }
            TAG_LEAF => {
                let klen = take(pos, 1)?[0] as usize;
                let key = take(pos, klen)?.to_vec();
                let vlen = u32::from_le_bytes(take(pos, 4)?.try_into().expect("4 bytes")) as usize;
                let value = take(pos, vlen)?.to_vec();
                Ok(self.alloc(Node::Leaf { key, value }))
            }
            TAG_NODE => {
                let crit = u16::from_be_bytes(take(pos, 2)?.try_into().expect("2 bytes"));
                let l = self.decode(b, pos, depth + 1)?;
                let r = self.decode(b, pos, depth + 1)?;
                Ok(self.alloc(Node::Inner { crit, child: [l, r] }))
            }
            _ => Err("bad tag"),
        }
    }

    pub fn stub_first_leaf(&mut self) -> bool {
        let Some(i) = self.nodes.iter().position(|n| matches!(n, Node::Leaf { .. })) else {
            return false;
        };
        let h = self.hash_of(i as u32);
        self.nodes[i] = Node::Stub(h);
        true
    }

    pub fn root_hash(&mut self) -> Hash {
        match self.root {
            None => EMPTY_ROOT,
            Some(r) => self.hash_of(r),
        }
    }

    fn hash_of(&mut self, id: u32) -> Hash {
        if let Some(h) = self.hashes[id as usize] {
            return h;
        }
        let h = match &self.nodes[id as usize] {
            Node::Leaf { key, value } => leaf_hash(key, value),
            Node::Stub(h) => *h,
            Node::Inner { crit, child } => {
                let (crit, child) = (*crit, *child);
                let l = self.hash_of(child[0]);
                let r = self.hash_of(child[1]);
                node_hash(crit, &l, &r)
            }
        };
        self.hashes[id as usize] = Some(h);
        h
    }

    fn walk(&mut self, key: &[u8]) -> Result<Option<(Path, u32)>, Pruned> {
        let Some(mut id) = self.root else { return Ok(None) };
        let mut path = Path::new();
        loop {
            self.visit(id);
            match &self.nodes[id as usize] {
                Node::Leaf { .. } => return Ok(Some((path, id))),
                Node::Stub(_) => return Err(Pruned),
                Node::Inner { crit, child } => {
                    let d = bit(key, *crit);
                    path.push((id, *crit, d));
                    id = child[d];
                }
            }
        }
    }

    fn leaf_key(&self, id: u32) -> &[u8] {
        match &self.nodes[id as usize] {
            Node::Leaf { key, .. } => key,
            _ => unreachable!("walk ends at a leaf"),
        }
    }

    fn leaf_value(&self, id: u32) -> &[u8] {
        match &self.nodes[id as usize] {
            Node::Leaf { value, .. } => value,
            _ => unreachable!("walk ends at a leaf"),
        }
    }

    fn leaf_kv(&self, id: u32) -> (Vec<u8>, Vec<u8>) {
        match &self.nodes[id as usize] {
            Node::Leaf { key, value } => (key.clone(), value.clone()),
            _ => unreachable!("walk ends at a leaf"),
        }
    }

    fn leftmost(&mut self, mut id: u32) -> Result<u32, Pruned> {
        loop {
            self.visit(id);
            match &self.nodes[id as usize] {
                Node::Leaf { .. } => return Ok(id),
                Node::Stub(_) => return Err(Pruned),
                Node::Inner { child, .. } => id = child[0],
            }
        }
    }

    pub fn get(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, Pruned> {
        let Some((_, leaf)) = self.walk(key)? else {
            return Ok(None);
        };
        Ok((self.leaf_key(leaf) == key).then(|| self.leaf_value(leaf).to_vec()))
    }

    pub fn insert(&mut self, key: &[u8], value: &[u8]) -> Result<(), Pruned> {
        let Some((path, leaf)) = self.walk(key)? else {
            let id = self.alloc(Node::Leaf {
                key: key.to_vec(),
                value: value.to_vec(),
            });
            self.root = Some(id);
            return Ok(());
        };
        let path = path.as_slice();
        let Some(c) = crit_bit(key, self.leaf_key(leaf)) else {
            if self.leaf_value(leaf) == value {
                return Ok(());
            }
            self.before_change(leaf);
            if let Node::Leaf { value: v, .. } = &mut self.nodes[leaf as usize] {
                v.clear();
                v.extend_from_slice(value);
            }
            self.invalidate(path);
            return Ok(());
        };
        let d = bit(key, c);
        let p = path.iter().position(|&(_, crit, _)| crit > c).unwrap_or(path.len());
        let displaced = if p < path.len() { path[p].0 } else { leaf };
        let new_leaf = self.alloc(Node::Leaf {
            key: key.to_vec(),
            value: value.to_vec(),
        });
        let child = if d == 0 {
            [new_leaf, displaced]
        } else {
            [displaced, new_leaf]
        };
        let inner = self.alloc(Node::Inner { crit: c, child });
        if p == 0 {
            self.root = Some(inner);
        } else {
            let (parent, _, pd) = path[p - 1];
            self.before_change(parent);
            if let Node::Inner { child, .. } = &mut self.nodes[parent as usize] {
                child[pd] = inner;
            }
        }
        self.invalidate(&path[..p]);
        Ok(())
    }

    pub fn remove(&mut self, key: &[u8]) -> Result<Option<Vec<u8>>, Pruned> {
        let Some((path, leaf)) = self.walk(key)? else {
            return Ok(None);
        };
        if self.leaf_key(leaf) != key {
            return Ok(None);
        }
        let v = self.leaf_value(leaf).to_vec();
        let path = path.as_slice();
        match path.len() {
            0 => self.root = None,
            n => {
                let (parent, _, d) = path[n - 1];
                let sibling = match &self.nodes[parent as usize] {
                    Node::Inner { child, .. } => child[1 - d],
                    _ => unreachable!("path holds internal nodes"),
                };
                if n == 1 {
                    self.root = Some(sibling);
                } else {
                    let (gp, _, gd) = path[n - 2];
                    self.before_change(gp);
                    if let Node::Inner { child, .. } = &mut self.nodes[gp as usize] {
                        child[gd] = sibling;
                    }
                }
                self.release(parent);
                self.invalidate(&path[..n - 1]);
            }
        }
        self.release(leaf);
        Ok(Some(v))
    }

    pub fn first_with_prefix(&mut self, prefix: &[u8]) -> Result<Option<KvPair>, Pruned> {
        let Some(mut id) = self.root else { return Ok(None) };
        let plen = (prefix.len() * 8) as u16;
        loop {
            self.visit(id);
            match &self.nodes[id as usize] {
                Node::Inner { crit, child } if *crit < plen => id = child[bit(prefix, *crit)],
                Node::Stub(_) => return Err(Pruned),
                _ => break,
            }
        }
        let leaf = self.leftmost(id)?;
        Ok(self.leaf_key(leaf).starts_with(prefix).then(|| self.leaf_kv(leaf)))
    }

    pub fn next_after(&mut self, after: &[u8], prefix: &[u8]) -> Result<Option<KvPair>, Pruned> {
        let Some((path, leaf)) = self.walk(after)? else {
            return Ok(None);
        };
        let path = path.as_slice();
        let right_of_last_left_turn = |tree: &Tree, upto: usize| -> Option<u32> {
            path[..upto]
                .iter()
                .rev()
                .find(|&&(_, _, d)| d == 0)
                .map(|&(id, _, _)| match &tree.nodes[id as usize] {
                    Node::Inner { child, .. } => child[1],
                    _ => unreachable!("path holds internal nodes"),
                })
        };
        let start = match crit_bit(after, self.leaf_key(leaf)) {
            None => right_of_last_left_turn(self, path.len()),
            Some(c) => {
                let p = path.iter().position(|&(_, crit, _)| crit > c).unwrap_or(path.len());
                if bit(after, c) == 0 {
                    Some(if p < path.len() { path[p].0 } else { leaf })
                } else {
                    right_of_last_left_turn(self, p)
                }
            }
        };
        let Some(start) = start else { return Ok(None) };
        let leaf = self.leftmost(start)?;
        Ok(self.leaf_key(leaf).starts_with(prefix).then(|| self.leaf_kv(leaf)))
    }

    pub fn prove(&mut self, key: &[u8]) -> Result<Option<MembershipProof>, Pruned> {
        self.root_hash();
        let Some((path, leaf)) = self.walk(key)? else {
            return Ok(None);
        };
        if self.leaf_key(leaf) != key {
            return Ok(None);
        }
        let path = path.as_slice();
        let mut steps = Vec::with_capacity(path.len());
        for &(id, crit, d) in path.iter().rev() {
            let sib = match &self.nodes[id as usize] {
                Node::Inner { child, .. } => child[1 - d],
                _ => unreachable!(),
            };
            steps.push((crit, self.hash_of(sib)));
        }
        Ok(Some(MembershipProof { steps }))
    }
}

pub fn verify_membership(root: &Hash, key: &[u8], value: &[u8], proof: &MembershipProof) -> bool {
    let mut acc = leaf_hash(key, value);
    let mut last_crit: Option<u16> = None;
    for &(crit, sib) in &proof.steps {
        if last_crit.is_some_and(|l| crit >= l) {
            return false;
        }
        last_crit = Some(crit);
        acc = if bit(key, crit) == 0 {
            node_hash(crit, &acc, &sib)
        } else {
            node_hash(crit, &sib, &acc)
        };
    }
    &acc == root
}

#[cfg(test)]
mod tests;
