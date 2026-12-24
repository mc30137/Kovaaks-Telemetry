//! Compact, exact match key for the settings printed by the official settlement.
//! Unknown, duplicated, or malformed measurements are never a matching key.
use sha2::{Digest, Sha256};

const FIELDS: [&str; 9] = [
    "Game Version",
    "FOVScale",
    "Sens Scale",
    "DPI",
    "FOV",
    "Horiz Sens",
    "Vert Sens",
    "Avg Time Dilation",
    "Avg Target Scale",
];

#[derive(Default)]
pub(super) struct Builder {
    values: [Option<String>; 9],
    invalid: bool,
}
impl Builder {
    pub(super) fn observe(&mut self, key: &str, val: &str) {
        if let Some(i) = FIELDS.iter().position(|k| *k == key) {
            self.invalid |= self.values[i].replace(val.trim().to_owned()).is_some();
        }
    }
    pub(super) fn finish(self) -> Option<[u8; 32]> {
        if self.invalid {
            return None;
        }
        let mut digest = Sha256::new();
        for (i, v) in self.values.into_iter().enumerate() {
            let v = v.filter(|s| !s.is_empty())?;
            if i < 3 {
                digest.update((v.len() as u64).to_le_bytes());
                digest.update(v.as_bytes())
            } else {
                let n = v.parse::<f64>().ok().filter(|x| x.is_finite() && *x > 0.)?;
                digest.update(n.to_bits().to_le_bytes());
            }
        }
        Some(digest.finalize().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_and_all_settings_required() {
        let key = |version: &str, n: usize, duplicate: bool| {
            let mut b = Builder::default();
            for (i, k) in FIELDS.iter().take(n).enumerate() {
                b.observe(
                    k,
                    if i == 0 {
                        version
                    } else if i < 3 {
                        "unit"
                    } else {
                        "1.0"
                    },
                )
            }
            if duplicate {
                b.observe("DPI", "1.0")
            };
            b.finish()
        };
        assert!(key("a", 9, false).is_some());
        assert_ne!(key("a", 9, false), key("b", 9, false));
        assert_eq!(key("a", 8, false), None);
        assert_eq!(key("a", 9, true), None);
    }
}
