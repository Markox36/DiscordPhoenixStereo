//! Byte patterns with wildcards and masks: `"48 8d 4c 24 ?? ff 15"`, `"48&fb 8d"`
//! (`XX&MM` matches when `byte & MM == XX & MM`).

pub struct Pat {
    val: Vec<u8>,
    mask: Vec<u8>,
    anchor: usize,
}

impl Pat {
    /// Panics on malformed or all-wildcard patterns: patterns are compile-time constants.
    pub fn new(s: &str) -> Pat {
        let (mut val, mut mask) = (Vec::new(), Vec::new());
        for tok in s.split_whitespace() {
            if tok == "??" {
                val.push(0);
                mask.push(0);
            } else if let Some((v, m)) = tok.split_once('&') {
                let (v, m) = (u8::from_str_radix(v, 16).unwrap(), u8::from_str_radix(m, 16).unwrap());
                val.push(v & m);
                mask.push(m);
            } else {
                val.push(u8::from_str_radix(tok, 16).unwrap());
                mask.push(0xFF);
            }
        }
        let anchor = mask.iter().position(|&m| m == 0xFF).expect("pattern needs one exact byte");
        Pat { val, mask, anchor }
    }

    pub fn len(&self) -> usize {
        self.val.len()
    }

    fn check(&self, h: &[u8], at: usize) -> bool {
        self.val
            .iter()
            .zip(&self.mask)
            .zip(&h[at..at + self.val.len()])
            .all(|((&v, &m), &b)| b & m == v)
    }

    pub fn find_all(&self, h: &[u8]) -> Vec<usize> {
        let n = self.val.len();
        let mut out = Vec::new();
        if h.len() < n {
            return out;
        }
        let (a, b, last) = (self.anchor, self.val[self.anchor], h.len() - n);
        let mut i = 0;
        while i <= last {
            let Some(p) = h[i + a..=last + a].iter().position(|&x| x == b) else { break };
            let s = i + p;
            if self.check(h, s) {
                out.push(s);
            }
            i = s + 1;
        }
        out
    }

    pub fn find_first(&self, h: &[u8]) -> Option<usize> {
        self.find_all(h).into_iter().next()
    }
}

#[cfg(test)]
mod tests {
    use super::Pat;

    #[test]
    fn exact_wildcard_and_mask() {
        let h = [0x00, 0x48, 0x8d, 0x4c, 0x24, 0x0c, 0xff, 0x15, 0x4c, 0x8d, 0x4e, 0x24, 0x0c, 0xff, 0x15];
        assert_eq!(Pat::new("48 8d 4c 24 ?? ff 15").find_all(&h), vec![1]);
        // 0x48 and 0x4c both match 48&fb; modrm 4c/4e differ so only the first has 4c
        assert_eq!(Pat::new("48&fb 8d 4c").find_all(&h), vec![1]);
        assert_eq!(Pat::new("48&fb 8d 4e&fe").find_all(&h), vec![8]);
        assert!(Pat::new("ff 15").find_all(&h[..7]).is_empty());
    }

    #[test]
    fn match_at_buffer_end() {
        assert_eq!(Pat::new("aa bb").find_all(&[0, 0xaa, 0xbb]), vec![1]);
    }
}
