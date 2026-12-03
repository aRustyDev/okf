---
name: okf-curate
description: Validate and improve local Open Knowledge Format bundles while preserving authored content.
---

# Curate OKF knowledge

Use `okf validate BUNDLE --format json` for specification findings and `okf lint BUNDLE --format json` for curation advice. Preserve unknown frontmatter keys and authored prose. A missing optional field or unresolved link can be reported for review without inventing information.

When asked to regenerate navigation, run `okf index BUNDLE --check` first and then `okf index BUNDLE`. Add `--strict` when unresolved local references should block publication. Indexing updates managed sections in `index.md` files. Review the resulting changes.

Retain meaningful timestamps and existing verification history. Keep attested computations unchanged unless the user explicitly requests an authorized edit.
