# Security

Report a vulnerability privately through
[GitHub's advisory form](https://github.com/Fraser-Isbester/cgraph/security/advisories/new),
not in a public issue. The latest release is the supported one.

What cgraph promises, and so what counts as a vulnerability:

- It makes no network connection except to a Postgres index you name.
- Indexing never runs code, hooks or filters from the repository, and never writes outside the
  index.
- No HTTP request can change the index or the repository.
- A page on another origin cannot read what `cgraph serve` shows.
- Text from a repository is never treated as markup or script.
- Email addresses never leave the index.

`cgraph serve` has no login, by design. Exposing it beyond your machine is up to you.
