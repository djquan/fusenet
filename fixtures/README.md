# Fixtures

Checked-in test inputs, so tests never need `par2`, `rar` or `unrar` at run time.

## Layout

`fixtures/<crate-suffix>/<case-name>/`, one directory per case. The crate suffix
is the crate name without `fusenet-` (`nzb`, `yenc`, `nntp`, `par2`, `rar`).
Case names are kebab-case, for example `fixtures/par2/two-files-damaged/`.

## Rule

Every case has a row in the table below. A fixture with no recorded command must
not be checked in.

| Path | Exercises | Command(s) | Tool and version |
|---|---|---|---|
