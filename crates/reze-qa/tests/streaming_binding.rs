use reze_qa::{sha256_hex, verify_receipt_binding, verify_receipt_binding_reader, GateStatus, QaReceipt, Severity};
use std::io::{self, Read};

struct Chunks<'a> { bytes: &'a [u8], max: usize, interrupt: bool, fail_after: Option<usize>, total: usize }
impl Read for Chunks<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if self.fail_after.is_some_and(|n| self.total >= n) {
            return Err(io::Error::other("deliberate read failure"));
        }
        let n = self.max.min(output.len()).min(self.bytes.len());
        output[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..]; self.total += n; Ok(n)
    }
}
fn check(receipt: Option<&QaReceipt>, bytes: &[u8], intent: Option<&[u8]>) {
    let expected = verify_receipt_binding(receipt, bytes, intent);
    for max in [7, 4093, 65536] {
        let reader = Chunks { bytes, max, interrupt: true, fail_after: None, total: 0 };
        assert_eq!(verify_receipt_binding_reader(receipt, reader, intent).unwrap(), expected);
    }
}

#[test]
fn streaming_and_existing_gates_agree_for_short_reads_and_hostile_receipts() {
    let bytes: Vec<u8> = (0..(2*65536+513)).map(|i| i as u8 ^ ((i/71) as u8)).collect();
    let intent = b"{\"closed_parts\":[\"a\"]}";
    let receipt = QaReceipt::new(sha256_hex(&bytes), Some(sha256_hex(intent)), true);
    assert_eq!(verify_receipt_binding(Some(&receipt), &bytes, Some(intent)),GateStatus::PassScope);
    check(Some(&receipt),&bytes,Some(intent));
    check(None,&bytes,Some(intent));
    check(Some(&receipt),&bytes[..bytes.len()-1],Some(intent));
    let mut changed=bytes.clone(); *changed.last_mut().unwrap() ^= 1;
    check(Some(&receipt),&changed,Some(intent)); changed.push(0);
    check(Some(&receipt),&changed,Some(intent));
    check(Some(&receipt),&bytes,Some(b"{}"));
    check(Some(&receipt),&bytes,None);
    let mut raw=b"\xef\xbb\xbf".to_vec();raw.extend_from_slice(intent);
    check(Some(&receipt),&bytes,Some(&raw));
    for version in ["0.1.0","0.1.1","0.1.2"] {
        let mut old=receipt.clone(); old.tool_version=version.into(); old.recompute_gate();
        check(Some(&old),&bytes,Some(intent));
        assert_eq!(verify_receipt_binding_reader(Some(&old),&bytes[..],Some(intent)).unwrap(),GateStatus::Fail);
    }
    let mut incomplete=receipt.clone(); incomplete.coverage_complete=false;incomplete.recompute_gate();
    check(Some(&incomplete),&bytes,Some(intent));
    let mut review=receipt.clone(); review.add_finding(Severity::Review,"REVIEW","a","negative");
    check(Some(&review),&bytes,Some(intent)); assert_eq!(review.gate,GateStatus::Review);
    let mut fail=receipt.clone();fail.add_finding(Severity::Fail,"FAIL","a","negative"); check(Some(&fail),&bytes,Some(intent));
    let mut contradiction=receipt.clone(); contradiction.metrics.degenerate_triangles=1; contradiction.recompute_gate();
    check(Some(&contradiction),&bytes,Some(intent));
    let mut corrupt=receipt.clone();corrupt.receipt_digest="wrong".into();check(Some(&corrupt),&bytes,Some(intent));
    let reader=Chunks{bytes:&bytes,max:4096,interrupt:true,fail_after:Some(4096),total:0};
    assert!(verify_receipt_binding_reader(Some(&receipt),reader,Some(intent)).is_err());
}

#[cfg(unix)]
#[test]
fn streaming_hashes_the_open_file_not_replaced_path() {
    let path=std::env::temp_dir().join(format!("reze-receipt-stream-{}",std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    let p=path.join("asset");let q=path.join("replacement");let bytes=b"original";
    let intent=b"{}";let receipt=QaReceipt::new(sha256_hex(bytes),Some(sha256_hex(intent)),true);
    std::fs::write(&p,bytes).unwrap();
    let open=std::fs::File::open(&p).unwrap();
    std::fs::write(&q,b"different").unwrap();std::fs::rename(q,&p).unwrap();
    assert_eq!(verify_receipt_binding_reader(Some(&receipt),open,Some(intent)).unwrap(),GateStatus::PassScope);
    assert_eq!(verify_receipt_binding_reader(Some(&receipt),std::fs::File::open(&p).unwrap(),Some(intent)).unwrap(),GateStatus::Fail);
    std::fs::remove_dir_all(&path).unwrap();
}
