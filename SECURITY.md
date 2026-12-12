# Security

dowserd runs as root and can read and write the memory of any process. Report a
vulnerability privately through
[GitHub's security advisories](https://github.com/ilijamt/dowser/security/advisories/new),
not in a public issue.

Known limits, which are not bugs: the API is plain HTTP, so the password and memory
contents are not encrypted on the network, and open mode (no password) lets anyone on
the network use dowser. `docs/dev/settings-and-security.md` explains how auth works.
