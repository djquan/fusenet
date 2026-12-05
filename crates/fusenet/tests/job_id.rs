//! A caller that stores a job's id as text gets the same id back.

use fusenet::JobId;

#[test]
fn a_job_id_stored_as_text_is_read_back_and_nothing_else_is() {
    let id = JobId::from_nzb_bytes(b"<nzb/>");
    assert_eq!(JobId::from_hex(&id.to_string()), Some(id));
    assert_eq!(JobId::from_hex(&id.to_string().to_uppercase()), None);
    assert_eq!(JobId::from_hex("not an id"), None);
}
