use std::path::{Path, PathBuf};

use nd_types::Seq;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenBatch {
    pub batch: u64,
    pub first_seq: Seq,
    pub last_seq: Seq,
    pub quote: bool,
    pub l1: bool,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub op_count: usize,
    #[serde(default)]
    pub da_hash: Option<String>,
    #[serde(default)]
    pub prover: Option<String>,
    #[serde(default)]
    pub prove_ms: Option<u64>,
    #[serde(default)]
    pub proof_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness_bytes: Option<usize>,
    #[serde(default)]
    pub prev_root: Option<String>,
    #[serde(default)]
    pub new_root: Option<String>,
    #[serde(default)]
    pub prev_regs: Option<String>,
    #[serde(default)]
    pub new_regs: Option<String>,
}

impl ProvenBatch {
    pub fn validate_custody(&self) -> Result<(), &'static str> {
        if self.batch == 0 || self.first_seq == 0 || self.first_seq > self.last_seq.saturating_add(1) {
            return Err("expected a custody batch and a valid sequence range");
        }
        let valid = |word: &str| {
            let hex = word.strip_prefix("0x").unwrap_or(word);
            hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit())
        };
        for pair in [(&self.prev_root, &self.new_root), (&self.prev_regs, &self.new_regs)] {
            match pair {
                (None, None) => {}
                (Some(a), Some(b)) if valid(a) && valid(b) => {}
                _ => return Err("expected paired 32-byte commitments"),
            }
        }
        if self.prev_regs.is_some() && self.prev_root.is_none() {
            return Err("registers require roots");
        }
        if let Some(hash) = &self.da_hash
            && (!self.l1 || !valid(hash))
        {
            return Err("expected a 32-byte DA hash for an L1 batch");
        }
        Ok(())
    }

    fn follows(&self, prev: &Self) -> bool {
        let linked = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => a
                .trim_start_matches("0x")
                .eq_ignore_ascii_case(b.trim_start_matches("0x")),
            _ => true,
        };
        prev.last_seq.checked_add(1) == Some(self.first_seq)
            && linked(&prev.new_root, &self.prev_root)
            && linked(&prev.new_regs, &self.prev_regs)
    }
}

pub struct Proven {
    path: PathBuf,
    log_path: PathBuf,
    batches: Vec<ProvenBatch>,
}

fn read_jsonl(path: &Path, into: &mut Vec<ProvenBatch>) {
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(b) = serde_json::from_str::<ProvenBatch>(line) {
                Proven::merge_batch(into, b);
            }
        }
    }
}

impl Proven {
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("proven.json");
        let log_path = dir.join("proven.jsonl");
        let mut batches: Vec<ProvenBatch> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<Vec<ProvenBatch>>(&t).ok())
            .unwrap_or_default();
        read_jsonl(&log_path, &mut batches);
        Self {
            path,
            log_path,
            batches,
        }
    }

    fn rewrite(&self) -> std::io::Result<()> {
        use std::io::Write;
        let tmp = self.log_path.with_extension("jsonl.tmp");
        {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            for item in &self.batches {
                serde_json::to_writer(&mut f, item)?;
                f.write_all(b"\n")?;
            }
            f.flush()?;
        }
        std::fs::rename(&tmp, &self.log_path)
    }

    fn merge_batch(batches: &mut Vec<ProvenBatch>, b: ProvenBatch) -> bool {
        match batches.binary_search_by_key(&b.batch, |x| x.batch) {
            Ok(i) => {
                let same = (batches[i].first_seq, batches[i].last_seq) == (b.first_seq, b.last_seq);
                if !same
                    || batches
                        .get(i + 1)
                        .is_some_and(|next| b.batch.checked_add(1) == Some(next.batch) && !next.follows(&b))
                {
                    batches.truncate(i + 1);
                }
                batches[i] = b;
                false
            }
            Err(i) => {
                let is_append = i == batches.len();
                batches.insert(i, b);
                is_append
            }
        }
    }

    pub fn record(&mut self, b: ProvenBatch) -> std::io::Result<()> {
        let index = self.batches.binary_search_by_key(&b.batch, |x| x.batch);
        b.validate_custody().map_err(std::io::Error::other)?;
        let i = index.unwrap_or_else(|i| i);
        if i > 0 {
            let prev = &self.batches[i - 1];
            if prev.batch.checked_add(1) == Some(b.batch) && !b.follows(prev) {
                return Err(std::io::Error::other("custody report disagrees with preceding batch"));
            }
        }
        if let Some(next) = self.batches.get(i + usize::from(index.is_ok()))
            && b.batch.checked_add(1) == Some(next.batch)
            && !next.follows(&b)
            && index.is_err()
        {
            return Err(std::io::Error::other("custody report disagrees with following batch"));
        }
        let is_append = matches!(index, Err(i) if i == self.batches.len());
        if is_append {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log_path)?;
            serde_json::to_writer(&mut f, &b)?;
            f.write_all(b"\n")?;
            self.batches.push(b);
            return Ok(());
        }

        let previous = self.batches.clone();
        Self::merge_batch(&mut self.batches, b);
        if let Err(e) = self.rewrite() {
            self.batches = previous;
            return Err(e);
        }
        if self.path.exists() {
            let _ = std::fs::remove_file(&self.path);
        }
        Ok(())
    }

    pub fn covering(&self, seq: Seq) -> Option<&ProvenBatch> {
        let i = self.batches.partition_point(|b| b.last_seq < seq);
        self.batches.get(i).filter(|b| b.first_seq <= seq && seq <= b.last_seq)
    }

    pub fn proven_seq(&self) -> Seq {
        self.batches.iter().map(|b| b.last_seq).max().unwrap_or(0)
    }

    pub fn recent(&self, limit: usize) -> Vec<ProvenBatch> {
        self.batches[self.batches.len().saturating_sub(limit)..].to_vec()
    }

    pub fn last_batch_at(&self) -> Option<u64> {
        self.batches.iter().map(|b| b.at).max()
    }

    pub fn progress_through(&self, batch: Option<u64>) -> (Seq, Option<u64>) {
        let end = batch.map_or(self.batches.len(), |n| self.batches.partition_point(|b| b.batch <= n));
        let prefix = &self.batches[..end];
        (
            prefix.iter().map(|b| b.last_seq).max().unwrap_or(0),
            prefix.iter().map(|b| b.at).max(),
        )
    }

    pub fn settlement(&self, seq: Seq) -> Value {
        match self.covering(seq) {
            Some(b) => json!({ "batch": b.batch, "status": "proven", "quote": b.quote, "l1": b.l1 }),
            None => json!({ "batch": null, "status": "proving", "quote": null, "l1": null }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(batch: u64, first_seq: Seq, last_seq: Seq) -> ProvenBatch {
        ProvenBatch {
            batch,
            first_seq,
            last_seq,
            quote: false,
            l1: false,
            at: batch,
            op_count: 0,
            da_hash: None,
            prover: None,
            prove_ms: None,
            proof_bytes: None,
            witness_bytes: None,
            prev_root: None,
            new_root: None,
            prev_regs: None,
            new_regs: None,
        }
    }

    #[test]
    fn custody_commitments_and_write_failures() {
        let dir = std::env::temp_dir().join(format!("nd-commitments-{}", std::process::id()));
        let mut p = Proven::load(&dir);
        let mut one = b(1, 1, 10);
        one.new_root = Some("01".repeat(32));
        assert!(one.validate_custody().is_err());
        one.prev_root = Some("00".repeat(32));
        assert!(one.validate_custody().is_ok());
        assert!(p.record(one.clone()).is_err());
        assert_eq!(p.proven_seq(), 0);
        std::fs::create_dir(&dir).unwrap();
        p.record(one.clone()).unwrap();
        let mut two = b(2, 11, 10);
        two.prev_root = Some("02".repeat(32));
        two.new_root = Some("03".repeat(32));
        assert!(p.record(two.clone()).is_err());
        two.prev_root = one.new_root.clone();
        p.record(two).unwrap();
        assert_eq!(Proven::load(&dir).batches.len(), 2);
        one.new_root = Some("04".repeat(32));
        p.record(one).unwrap();
        assert_eq!(Proven::load(&dir).batches.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn covering_and_restart() {
        let dir = std::env::temp_dir().join(format!("nd-proven-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let mut p = Proven::load(&dir);
        p.record(b(1, 1, 10)).expect("write");
        p.record(b(2, 11, 10)).expect("write");
        p.record(b(3, 11, 20)).expect("write");
        assert_eq!(p.covering(5).map(|x| x.batch), Some(1));
        assert_eq!(p.covering(11).map(|x| x.batch), Some(3));
        assert_eq!(p.covering(21), None);
        assert_eq!(p.proven_seq(), 20);
        assert_eq!(p.progress_through(Some(0)), (0, None));
        assert_eq!(p.progress_through(Some(1)), (10, Some(1)));
        assert_eq!(p.progress_through(Some(2)), (10, Some(2)));
        assert_eq!(p.progress_through(Some(4)), (20, Some(3)));
        assert_eq!(p.progress_through(None), (20, Some(3)));
        assert_eq!(Proven::load(&dir).batches, p.batches);
        p.record(b(1, 1, 12)).expect("write");
        assert_eq!(p.batches.len(), 1);
        assert_eq!(p.settlement(12)["status"], json!("proven"));
        assert_eq!(p.settlement(13)["status"], json!("proving"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
