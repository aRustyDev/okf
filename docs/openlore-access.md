# Local OpenLore guest access

Local OpenLore views use the `guest` role when the manifest contains OpenLore
authorization fields (`roles`, `identities`, `default`, `allow_keyless`,
`unknown_identity`, or any docset `access` block). A docset is visible only
when its `access.allow.guest` is `ro` and `guest` is not listed in its
`access.deny`. Matching deny entries take precedence. `visible_docsets` can
narrow this view, never expand it. Nested docsets remain separate ownership
boundaries even when they are hidden, and aliases do not bypass those
boundaries. Unsupported grant types and writable guest grants fail closed.

The local process does not authenticate an OpenLore identity. Named identities,
their roles and home ownership, delegation, capability rules and token scopes
are not available as local authority, and identity names or configuration
values cannot elevate the view. The browser server's randomly generated token
authenticates access to that local captured view; it is not an OpenLore login.
The guest scope does not establish that the upstream server allows anonymous
SSH or HTTP authentication: that also depends on server configuration.

This is a scoping feature, not a security boundary against the local OS user:
the user can access any underlying files and configuration permitted by the OS.
Changes to the manifest invalidate the captured browser view and require a
restart. Server-enforced, named-user access requires authenticating to the
OpenLore server, obtaining its scoped data, and checking authorization again
when that data is used. Copies already read cannot be revoked retroactively.

For compatibility, a manifest with no authorization fields retains the older
local filesystem behavior. A legacy manifest with authorization fields is
treated as policy-bearing, and its old `default` and per-identity `docsets`
grants do not grant local access. Add an explicit guest `ro` grant for each
docset that may be read locally, or use the authenticated server's own view.
