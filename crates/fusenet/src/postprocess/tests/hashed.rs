//! Files the download hashed as it wrote them: verification takes the hashes instead of reading
//! the files again, and finds exactly what reading them finds.

use std::time::Duration;

use super::classes::{DOD2, PAYLOAD};
use super::obfuscated::{OBFUSCATED, hex_of};
use super::support::{Recorder, Rig, failure, finished, hashes, names};
use crate::error::JobError;
use crate::options::PostProcess;
use crate::postprocess::{PostOutcome, Update};

#[test]
fn a_file_the_download_hashed_is_not_read_again_to_verify_it() {
    let mut rig = Rig::new("unread");
    rig.add_case(DOD2);
    rig.written_by_the_download("post.par2");
    for name in PAYLOAD {
        assert!(rig.hashed(name), "{name}");
    }
    rig.flip_byte_unseen("alpha.bin", 77_777);
    let done = finished(rig.run(PostProcess::Verify).0);
    assert_eq!(
        done.report.damaged_files, 0,
        "the byte flipped behind the processor's back was never read"
    );
}

#[test]
fn a_file_that_changed_since_the_download_hashed_it_is_read() {
    let mut rig = Rig::new("reread");
    rig.add_case(DOD2);
    rig.written_by_the_download("post.par2");
    let path = rig.path("alpha.bin");
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    rig.flip_byte("alpha.bin", 77_777);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified + Duration::from_secs(1))
        .unwrap();
    assert!(matches!(
        failure(rig.run(PostProcess::Verify).0),
        JobError::Damaged {
            files: 1,
            blocks_needed: 1,
            ..
        }
    ));
}

/// What a test does to the files before the download writes them.
type Damage = Box<dyn Fn(&mut Rig)>;

/// What a run of the processor came to, without the paths of its scratch directory.
fn summary(outcome: Result<PostOutcome, JobError>, recorder: &Recorder) -> String {
    let events: Vec<_> = recorder
        .updates()
        .into_iter()
        .filter(|update| !matches!(update, Update::Fraction(_)))
        .collect();
    match outcome {
        Ok(PostOutcome::Finished(done)) => format!(
            "finished {:?} {:?} damaged {} repaired {:?} removed {:?} {events:?}",
            hashes(&done.results),
            names(&done.results),
            done.report.damaged_files,
            done.report.repaired,
            done.removed
                .iter()
                .map(|(_, name)| name)
                .collect::<Vec<_>>(),
        ),
        Ok(other) => format!("{other:?} {events:?}"),
        Err(error) => format!("failed {error:?} {events:?}"),
    }
}

#[test]
fn the_hashes_the_download_made_find_exactly_what_reading_the_files_finds() {
    let alpha = hex_of(OBFUSCATED, "alpha.bin");
    let index = hex_of(OBFUSCATED, "post.par2");
    let scenarios: Vec<(&str, &str, &str, Damage)> = vec![
        ("intact", DOD2, "post.par2", Box::new(|_| {})),
        (
            "a byte the server got wrong",
            DOD2,
            "post.par2",
            Box::new(|rig| rig.flip_byte("alpha.bin", 77_777)),
        ),
        (
            "bytes wrong in each file, first and last slices among them",
            DOD2,
            "post.par2",
            Box::new(|rig| {
                rig.flip_byte("alpha.bin", 0);
                rig.flip_byte("beta.bin", 69_999);
                rig.flip_byte("gamma.txt", 29_000);
            }),
        ),
        (
            "an article missing",
            DOD2,
            "post.par2",
            Box::new(|rig| rig.drop_bytes("beta.bin", 20_000..30_000)),
        ),
        ("obfuscated", OBFUSCATED, &index, Box::new(|_| {})),
        (
            "obfuscated and damaged",
            OBFUSCATED,
            &index,
            Box::new(move |rig| rig.flip_byte(&alpha, 77_777)),
        ),
    ];
    for (scenario, case, index, damage) in &scenarios {
        for mode in [PostProcess::Verify, PostProcess::Unpack] {
            let mut read = Rig::new("read");
            read.add_case(case);
            damage(&mut read);
            let (outcome, recorder) = read.run(mode);
            let by_reading = summary(outcome, &recorder);

            let mut written = Rig::new("written");
            written.add_case(case);
            damage(&mut written);
            written.written_by_the_download(index);
            let hashed = written
                .files
                .iter()
                .filter(|file| file.hashes.is_some())
                .count();
            assert!(hashed >= 2, "{scenario}: {hashed} files hashed");
            let (outcome, recorder) = written.run(mode);
            let by_hashes = summary(outcome, &recorder);

            assert_eq!(by_hashes, by_reading, "{scenario}, {mode:?}");
        }
    }
}

#[test]
fn a_file_with_a_missing_article_is_hashed_and_not_read_again_to_verify_it() {
    let mut rig = Rig::new("holed");
    rig.add_case(DOD2);
    rig.drop_bytes("beta.bin", 20_000..30_000);
    rig.written_by_the_download("post.par2");
    for name in PAYLOAD {
        assert!(rig.hashed(name), "{name}");
    }
    rig.flip_byte_unseen("beta.bin", 69_999);
    assert!(
        matches!(
            failure(rig.run(PostProcess::Verify).0),
            JobError::Damaged {
                files: 1,
                blocks_needed: 2,
                ..
            }
        ),
        "the hole's two slices are found, the byte flipped behind the processor's back in another slice is not"
    );
}
