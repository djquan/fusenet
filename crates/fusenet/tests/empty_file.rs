//! A post that carries an empty file, through the real engine and the real test server. Its one
//! article answers 430, and the PAR2 set, which describes the empty file, makes it again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet::PostProcess;
use fusenet_testserver::{ArticleSource, Faults};
use md5::{Digest, Md5};
use support::*;

const SLICE: usize = 4096;

fn md5(data: &[u8]) -> [u8; 16] {
    Md5::digest(data).into()
}

fn packet(set: [u8; 16], kind: &[u8; 16], body: &[u8]) -> Vec<u8> {
    let mut hashed = set.to_vec();
    hashed.extend_from_slice(kind);
    hashed.extend_from_slice(body);
    let mut out = b"PAR2\0PKT".to_vec();
    out.extend_from_slice(&(64 + body.len() as u64).to_le_bytes());
    out.extend_from_slice(&md5(&hashed));
    out.extend(hashed);
    out
}

/// A PAR2 index that describes `files`, every one of them recoverable, with no recovery blocks.
fn par2_index(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut described: Vec<([u8; 16], &str, &[u8])> = files
        .iter()
        .map(|&(name, data)| {
            let mut id = md5(&data[..data.len().min(16 * 1024)]).to_vec();
            id.extend_from_slice(&(data.len() as u64).to_le_bytes());
            id.extend_from_slice(name.as_bytes());
            (md5(&id), name, data)
        })
        .collect();
    described.sort_by_key(|&(id, _, _)| u128::from_le_bytes(id));
    let mut main = (SLICE as u64).to_le_bytes().to_vec();
    main.extend_from_slice(&(described.len() as u32).to_le_bytes());
    for (id, _, _) in &described {
        main.extend_from_slice(id);
    }
    let set = md5(&main);
    let mut out = packet(set, b"PAR 2.0\0Main\0\0\0\0", &main);
    for &(id, name, data) in &described {
        let mut body = id.to_vec();
        body.extend_from_slice(&md5(data));
        body.extend_from_slice(&md5(&data[..data.len().min(16 * 1024)]));
        body.extend_from_slice(&(data.len() as u64).to_le_bytes());
        body.extend_from_slice(name.as_bytes());
        body.resize(body.len().next_multiple_of(4), 0);
        out.extend(packet(set, b"PAR 2.0\0FileDesc", &body));
        if !data.is_empty() {
            let mut body = id.to_vec();
            for chunk in data.chunks(SLICE) {
                let mut slice = chunk.to_vec();
                slice.resize(SLICE, 0);
                body.extend_from_slice(&md5(&slice));
                body.extend_from_slice(&crc32fast::hash(&slice).to_le_bytes());
            }
            out.extend(packet(set, b"PAR 2.0\0IFSC\0\0\0\0", &body));
        }
    }
    out
}

/// Posts `payload` and a PAR2 index of it and of `empty.txt` under the names given, and an NZB
/// that also lists the empty file under `empty_subject`, whose one article the server lacks.
async fn post_with_a_lost_empty_file(
    payload: &str,
    index: &str,
    empty_subject: &str,
) -> (Rig, Vec<u8>) {
    let data = noise(7, 3 * SLICE);
    let par2 = par2_index(&[("a.bin", &data), ("empty.txt", &[])]);
    let source = ArticleSource::Files {
        files: vec![(payload.into(), data), (index.into(), par2)],
        part_size: 10_000,
    };
    let rig = Rig::start(source, Faults::default(), false, 2).await;
    let nzb = String::from_utf8(rig.nzb()).unwrap().replace(
        "</nzb>",
        &format!(
            "<file poster=\"p\" date=\"1\" subject=\"&quot;{empty_subject}&quot; yEnc (1/1)\">\n\
             <groups><group>g</group></groups>\n\
             <segments><segment bytes=\"120\" number=\"1\">lost.empty@fusenet.test</segment></segments>\n\
             </file>\n</nzb>"
        ),
    );
    (rig, nzb.into_bytes())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_empty_file_the_set_names_is_made_again_and_the_job_completes() {
    let (rig, nzb) = post_with_a_lost_empty_file("a.bin", "post.par2", "empty.txt").await;
    let (result, events) = rig.run_nzb_observed(nzb, PostProcess::Repair).await;
    let report = result.unwrap();
    assert_eq!(std::fs::read(rig.output("empty.txt")).unwrap(), b"");
    assert_eq!(report.missing.len(), 1, "the empty file's one article");
    assert_eq!(report.uncovered_missing, None);
    assert!(warnings(&events).is_empty(), "{events:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_empty_file_whose_name_says_nothing_is_made_again_with_no_warning() {
    let (rig, nzb) =
        post_with_a_lost_empty_file("3c4d5e6f7081", "92a3b4c5d6e7", "0a1b2c3d4e5f").await;
    let (result, events) = rig.run_nzb_observed(nzb, PostProcess::Repair).await;
    let report = result.unwrap();
    assert_eq!(std::fs::read(rig.output("empty.txt")).unwrap(), b"");
    assert_eq!(
        std::fs::read(rig.output("a.bin")).unwrap(),
        noise(7, 3 * SLICE)
    );
    assert_eq!(report.uncovered_missing, None);
    assert!(warnings(&events).is_empty(), "{events:?}");
}
