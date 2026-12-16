# PeerDesk 分支备份 · 2026-12-16

这是清理旧实验分支之前的 408 个远端分支头，已包含 P0.3 的合并点 451261a。仅用于恢复，不用于构建。归档的父提交保留各分支原来的 Git 对象，未把它们合进 v1-codex。heads.tsv 的第三列为 1 表示该提交已在 451261a 的历史中。摘取过的改动请单独核对。

在普通克隆中查询并取回单个旧版本。将示例分支名换为目标名称。最后一行只创建本地分支，不切换工作区。

~~~sh
tag=archive/peerdesk-20261216
git fetch --no-tags origin "refs/tags/$tag:refs/tags/$tag"
name=codex/p03-encode-budget
sha=$(git show "$tag:heads.tsv" | awk -F '\t' -v n="$name" '$1==n {print $2}')
test -n "$sha" && git cat-file -e "$sha^{commit}" && git branch "recovered/$name" "$sha"
~~~
