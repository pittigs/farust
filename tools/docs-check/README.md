# docs-check

Finds dead links in the Markdown files of this repository:

| Message | Meaning |
|---|---|
| `no such file` | the linked file or folder does not exist |
| `no such heading` | the file exists, but GitHub makes no such anchor for it |
| `cannot read the linked file` | the linked Markdown file is not readable as UTF-8 text |
| `contains TEXT` | the line has a text given with `--forbid` |

It reads `[text](target)`, `src="..."` and `href="..."` outside of code. A target that starts with `/` counts
from the folder you run it in. Web addresses are not checked, and neither are reference links
(`[text][name]`), which the docs do not use.

The tool is an experiment with the language [Blood](https://github.com/anomalyco/blood) (pre-alpha). It is
optional: neither the game nor CI uses it. The compiler version is set in `package.blood`.

## Use

Needs Blood 0.0.30 and Clang 16 or newer.

```sh
(cd tools/docs-check && blood build docs_check.main -o docs-check)
git ls-files -z '*.md' | xargs -0 tools/docs-check/docs-check
# keys of the old issue tracker; PLAN.md keeps them as history
git ls-files -z '*.md' ':!docs/PLAN.md' | xargs -0 tools/docs-check/docs-check --forbid SEB-
```

Exit code: `0` without findings, `1` with findings, `2` for wrong usage or an unreadable file.
`xargs` turns any of these but `0` into `123`.

## Change

`cd tools/docs-check && blood check && blood lint && blood test`
