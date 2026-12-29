use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sha256_file_opt(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Ok("MISSING".to_string());
    }
    let bytes =
        fs::read(path).map_err(|e| format!("failed reading '{}': {e}", path.display()))?;
    Ok(sha256_bytes(&bytes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Word,
    Num,
    Op,
    Delim,
    Lit,
}

fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'{' | b'}' | b'[' | b']' | b';' | b',')
}

fn is_word_start(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

fn is_word_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Normalize Rust source for Salsa-style comment & whitespace early-cutoff:
/// - Strips `//...` line comments and nested `/*...*/` block comments.
/// - Preserves string (`"..."`, `r#"..."#`, `b"..."`, `br#"..."#`) and char (`'...'`) literals.
/// - Collapses insignificant whitespace while keeping token boundaries unambiguous.
pub fn normalize_rust_source(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut prev_kind: Option<TokKind> = None;
    let mut saw_sep = false;

    let emit_sep_if_needed =
        |out: &mut String, prev: Option<TokKind>, cur: TokKind, saw_sep: bool| {
            if !saw_sep {
                return;
            }
            if let Some(p) = prev {
                let need = matches!(
                    (p, cur),
                    (TokKind::Word | TokKind::Num, TokKind::Word | TokKind::Num)
                        | (TokKind::Op, TokKind::Op)
                        | (TokKind::Word | TokKind::Num, TokKind::Lit)
                        | (TokKind::Lit, TokKind::Word | TokKind::Num)
                        | (TokKind::Num, TokKind::Op)
                );
                if need {
                    out.push(' ');
                }
            }
        };

    while i < len {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            saw_sep = true;
            i += 1;
            continue;
        }

        // Line comment `//...`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            saw_sep = true;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Nested block comment `/* ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            saw_sep = true;
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Raw string literal: r"...", r#"..."#, br"...", br#"..."#
        let raw_prefix = if (b == b'r' || b == b'b') && i + 1 < len {
            let start_r = if b == b'b' && bytes[i + 1] == b'r' {
                Some(i + 2)
            } else if b == b'r' {
                Some(i + 1)
            } else {
                None
            };
            if let Some(mut j) = start_r {
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    Some((j + 1, hashes))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Some((mut j, hashes)) = raw_prefix {
            emit_sep_if_needed(&mut out, prev_kind, TokKind::Lit, saw_sep);
            while j < len {
                if bytes[j] == b'"' {
                    let mut k = j + 1;
                    let mut matched = 0usize;
                    while matched < hashes && k < len && bytes[k] == b'#' {
                        matched += 1;
                        k += 1;
                    }
                    if matched == hashes {
                        j = k;
                        break;
                    }
                }
                j += 1;
            }
            out.push_str(&src[i..j.min(len)]);
            i = j.min(len);
            prev_kind = Some(TokKind::Lit);
            saw_sep = false;
            continue;
        }

        // Byte string `b"..."` or normal string `"..."`
        if b == b'"' || (b == b'b' && i + 1 < len && bytes[i + 1] == b'"') {
            emit_sep_if_needed(&mut out, prev_kind, TokKind::Lit, saw_sep);
            let mut j = if b == b'b' { i + 2 } else { i + 1 };
            while j < len {
                if bytes[j] == b'\\' {
                    j = (j + 2).min(len);
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            out.push_str(&src[i..j.min(len)]);
            i = j.min(len);
            prev_kind = Some(TokKind::Lit);
            saw_sep = false;
            continue;
        }

        // Char or lifetime `'...`
        if b == b'\'' || (b == b'b' && i + 1 < len && bytes[i + 1] == b'\'') {
            let q_idx = if b == b'b' { i + 1 } else { i };
            if q_idx + 1 < len {
                let mut j = q_idx + 1;
                if bytes[j] == b'\\' {
                    j = (j + 2).min(len);
                    while j < len && bytes[j] != b'\'' {
                        j += 1;
                    }
                    if j < len && bytes[j] == b'\'' {
                        j += 1;
                        emit_sep_if_needed(&mut out, prev_kind, TokKind::Lit, saw_sep);
                        out.push_str(&src[i..j]);
                        i = j;
                        prev_kind = Some(TokKind::Lit);
                        saw_sep = false;
                        continue;
                    }
                } else {
                    // Check for single-char literal `'x'` vs lifetime `'a`
                    let ch_len = src[j..]
                        .chars()
                        .next()
                        .map(|c| c.len_utf8())
                        .unwrap_or(1);
                    if j + ch_len < len && bytes[j + ch_len] == b'\'' {
                        let end = j + ch_len + 1;
                        emit_sep_if_needed(&mut out, prev_kind, TokKind::Lit, saw_sep);
                        out.push_str(&src[i..end]);
                        i = end;
                        prev_kind = Some(TokKind::Lit);
                        saw_sep = false;
                        continue;
                    }
                }
            }
        }

        // Word or numeric token (ident / keyword / number)
        if is_word_start(b) {
            let start = i;
            if b >= 0x80 {
                let ch_len = src[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                i += ch_len;
            } else {
                i += 1;
            }
            while i < len {
                if bytes[i] >= 0x80 {
                    let ch_len = src[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                    i += ch_len;
                } else if is_word_cont(bytes[i]) {
                    i += 1;
                } else {
                    break;
                }
            }
            let cur_kind = if b.is_ascii_digit() {
                TokKind::Num
            } else {
                TokKind::Word
            };
            emit_sep_if_needed(&mut out, prev_kind, cur_kind, saw_sep);
            out.push_str(&src[start..i]);
            prev_kind = Some(cur_kind);
            saw_sep = false;
            continue;
        }

        // Delimiter vs Operator
        let cur_kind = if is_delim(b) {
            TokKind::Delim
        } else {
            TokKind::Op
        };
        emit_sep_if_needed(&mut out, prev_kind, cur_kind, saw_sep);
        out.push(b as char);
        i += 1;
        prev_kind = Some(cur_kind);
        saw_sep = false;
    }

    out
}

/// Computes a deterministic SHA-256 over a PE/COFF DLL while zeroing volatile
/// COFF `TimeDateStamp` and `CheckSum` header fields so semantically identical
/// builds match cleanly for Salsa compiled-artifact early cutoff.
pub fn pe_deterministic_abi_sha256(dll_bytes: &[u8]) -> String {
    let mut buf = dll_bytes.to_vec();
    if buf.len() >= 0x40 && &buf[0..2] == b"MZ" {
        let pe_off = u32::from_le_bytes([buf[0x3c], buf[0x3d], buf[0x3e], buf[0x3f]]) as usize;
        if pe_off + 24 <= buf.len() && &buf[pe_off..pe_off + 4] == b"PE\0\0" {
            // COFF TimeDateStamp at pe_off + 8..12
            buf[pe_off + 8..pe_off + 12].fill(0);
            // Optional header CheckSum at pe_off + 24 + 64..68 (if PE32/PE32+)
            let csum_off = pe_off + 24 + 64;
            if csum_off + 4 <= buf.len() {
                buf[csum_off..csum_off + 4].fill(0);
            }
        }
    }
    sha256_bytes(&buf)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EarlyCutoffStage {
    RawSourceUnchanged,
    CommentOrWhitespaceOnly,
    CompiledArtifactUnchanged,
    MeshDigestUnchanged,
}

impl EarlyCutoffStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RawSourceUnchanged => "raw_source_unchanged",
            Self::CommentOrWhitespaceOnly => "comment_or_whitespace_only",
            Self::CompiledArtifactUnchanged => "compiled_artifact_unchanged",
            Self::MeshDigestUnchanged => "mesh_digest_unchanged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceCheckResult {
    EarlyCutoff(EarlyCutoffStage),
    Changed {
        raw_sha256: String,
        normalized_sha256: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SalsaStats {
    pub revision: u64,
    pub total_checks: u64,
    pub raw_cutoffs: u64,
    pub comment_whitespace_cutoffs: u64,
    pub compiled_cutoffs: u64,
    pub mesh_cutoffs: u64,
    pub full_rebuilds: u64,
}

/// Salsa-style multi-stage early-cutoff memoization state for `reze-watch`.
#[derive(Debug, Default)]
pub struct SalsaWatchMemo {
    pub raw_source_sha256: Option<String>,
    pub normalized_source_sha256: Option<String>,
    pub compiled_abi_sha256: Option<String>,
    pub param_tag: Option<u64>,
    pub mesh_digest: Option<String>,
    pub frame_sha256: Option<String>,
    pub stats: SalsaStats,
}

impl SalsaWatchMemo {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_source(&mut self, bytes: &[u8]) -> SourceCheckResult {
        self.stats.total_checks += 1;
        let raw_sha = sha256_bytes(bytes);
        if self.raw_source_sha256.as_deref() == Some(raw_sha.as_str()) {
            self.stats.raw_cutoffs += 1;
            return SourceCheckResult::EarlyCutoff(EarlyCutoffStage::RawSourceUnchanged);
        }

        let norm_sha = match std::str::from_utf8(bytes) {
            Ok(txt) => sha256_bytes(normalize_rust_source(txt).as_bytes()),
            Err(_) => raw_sha.clone(),
        };

        if self.normalized_source_sha256.as_deref() == Some(norm_sha.as_str()) {
            // Update raw hash so subsequent identical saves also hit RawSourceUnchanged.
            self.raw_source_sha256 = Some(raw_sha);
            self.stats.comment_whitespace_cutoffs += 1;
            return SourceCheckResult::EarlyCutoff(EarlyCutoffStage::CommentOrWhitespaceOnly);
        }

        SourceCheckResult::Changed {
            raw_sha256: raw_sha,
            normalized_sha256: norm_sha,
        }
    }

    pub fn commit_source(&mut self, raw_sha256: String, normalized_sha256: String) {
        self.stats.revision += 1;
        self.raw_source_sha256 = Some(raw_sha256);
        self.normalized_source_sha256 = Some(normalized_sha256);
    }

    pub fn check_compiled(&mut self, abi_sha256: &str, param_tag: Option<u64>) -> bool {
        let same_abi = self.compiled_abi_sha256.as_deref() == Some(abi_sha256);
        let same_tag = param_tag.is_some() && self.param_tag == param_tag;
        if same_abi && same_tag {
            self.stats.compiled_cutoffs += 1;
            return true;
        }
        false
    }

    pub fn commit_compiled(&mut self, abi_sha256: String, param_tag: Option<u64>) {
        self.compiled_abi_sha256 = Some(abi_sha256);
        if param_tag.is_some() {
            self.param_tag = param_tag;
        }
    }

    pub fn check_mesh(&mut self, digest: &str) -> bool {
        if self.mesh_digest.as_deref() == Some(digest) {
            self.stats.mesh_cutoffs += 1;
            return true;
        }
        false
    }

    pub fn commit_frame(&mut self, mesh_digest: String, frame_sha256: String) {
        self.mesh_digest = Some(mesh_digest);
        self.frame_sha256 = Some(frame_sha256);
        self.stats.full_rebuilds += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salsa_normalizer_cuts_off_comments_and_whitespace_but_not_code_or_strings() {
        let base = "const LIVE_TWIST_RATE: f32 = 0.50;\nfn foo() -> i32 { 1 + 2 }\n";
        let comment_edit = "// header doc\nconst LIVE_TWIST_RATE: f32 = 0.50; /* inline /* nested */ */\nfn foo() -> i32 { 1 + 2 } // tail\n";
        let ws_edit = "const   LIVE_TWIST_RATE  :  f32  =  0.50 ;\n\nfn   foo ( )  ->  i32  {\n  1  +  2\n}\n";
        let code_edit = "const LIVE_TWIST_RATE: f32 = 0.51;\nfn foo() -> i32 { 1 + 2 }\n";
        let str_a = r#"const S: &str = "a // b";"#;
        let str_b = r#"const S: &str = "a // c";"#;

        assert_eq!(normalize_rust_source(base), normalize_rust_source(comment_edit));
        assert_eq!(normalize_rust_source(base), normalize_rust_source(ws_edit));
        assert_ne!(normalize_rust_source(base), normalize_rust_source(code_edit));
        assert_ne!(normalize_rust_source(str_a), normalize_rust_source(str_b));

        let mut memo = SalsaWatchMemo::new();
        let SourceCheckResult::Changed {
            raw_sha256,
            normalized_sha256,
        } = memo.check_source(base.as_bytes())
        else {
            panic!("first revision must be Changed");
        };
        memo.commit_source(raw_sha256, normalized_sha256);

        assert_eq!(
            memo.check_source(comment_edit.as_bytes()),
            SourceCheckResult::EarlyCutoff(EarlyCutoffStage::CommentOrWhitespaceOnly)
        );
        assert_eq!(
            memo.check_source(ws_edit.as_bytes()),
            SourceCheckResult::EarlyCutoff(EarlyCutoffStage::CommentOrWhitespaceOnly)
        );
        assert_eq!(
            memo.check_source(ws_edit.as_bytes()),
            SourceCheckResult::EarlyCutoff(EarlyCutoffStage::RawSourceUnchanged)
        );
        assert!(matches!(
            memo.check_source(code_edit.as_bytes()),
            SourceCheckResult::Changed { .. }
        ));
    }
}
