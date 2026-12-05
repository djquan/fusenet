# Security policy

fusenet reads input it cannot trust: NZB files from indexers, NNTP responses from news servers,
and yEnc, PAR2 and RAR data posted by anyone. A crash, hang, unbounded memory or disk use, a
write outside the output directory, or a TLS check that passes when it should fail is a
security bug.

## Reporting a vulnerability

Report it privately with GitHub's
[Report a vulnerability](https://github.com/djquan/fusenet/security/advisories/new) form. Do
not open a public issue.

Include the commit, the input that triggers the bug, what happened, and what you expected. The
input can be an NZB, an archive, a PAR2 set, or a transcript of the server's responses. A
reproducer for one of the targets in `fuzz/` is welcome.

## Supported versions

fusenet has no release yet. Fixes go to `main`.
