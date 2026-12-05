# Documents

Documents is a Bus v2 component reader. Home attaches its typed frame and sends
one authorized `localhost://` document URI. Documents requests read access to that
URI and reads at most 16 KiB. Outline and Document buttons show the retained text.
Runtime owns the read grant for exactly the launched URI, revision checks and
press delivery. Link targets stay plain text.

Chat Room and Assistant attachment opens show a Home refusal message with the
Library recovery step. Shared `elastos://` text opens in Library with its CID
and file name. Save a text file in Library, then open that file in Documents.

Build with `scripts/build-component-capsule.sh capsules/documents`.
The component reuses the docs-viewer Bus v2 reader and docs-model parser.
The old `/apps/documents/` path returns `web_projection_removed: documents`.
