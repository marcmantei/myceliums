<!-- BEGIN myceliums -->
<!-- v4, written by `myc setup-codex`: it updates this block and `myc setup-codex --uninstall` removes it, unless the block was edited; put your own text outside the markers -->
## Code navigation: myceliums
Structural questions go to the myceliums code graph first, not grep/rg:
- callers / callees of X: `myc callers X`, `myc callees X` (`--depth 3` for chains)
- what breaks if X or a file changes: `myc impact X`, `myc impact path/to/file`
- where or how something is implemented: `myc context "<question>"`
The myceliums MCP tools (`find_callers`, `find_callees`, `impact_of_change`, `search_code`) answer the same questions.
Graph answers are heuristic: when completeness matters, or a result says `Incomplete` or lists calls without an edge, read the source before answering.
grep/rg stay right for string literals, config values, log messages and non-code files.
<!-- END myceliums -->
