use super::*;

#[test]
fn an_address_on_the_local_network_is_private_and_one_on_the_internet_is_not() {
    for private in [
        "http://127.0.0.1:5076",
        "http://localhost:5076/api",
        "https://LOCALHOST",
        "http://192.168.1.20",
        "http://10.0.0.5:8080/",
        "http://172.16.3.4",
        "http://169.254.1.1",
        "http://[::1]:5076",
        "http://[fd12:3456::1]",
        "http://[fe80::1]",
        "http://nzbhydra2:5076",
        "http://hydra.local/api",
        "http://indexer.lan",
        "http://thing.internal",
        "http://hydra.home.arpa",
        "http://user:pass@10.1.1.1/path",
        "192.168.0.9:8080",
        "http://0.0.0.0",
    ] {
        assert!(is_private_host(private), "{private}");
    }
    for public in [
        "https://api.nzbgeek.info",
        "http://8.8.8.8",
        "https://203.0.113.9:443",
        "http://172.32.0.1",
        "http://[2001:db8::1]",
        "https://indexer.example.com:8443/path?x=1",
        "http://user:pass@indexer.example.com",
        "https://nzbs.localhost.example.com",
    ] {
        assert!(!is_private_host(public), "{public}");
    }
}
