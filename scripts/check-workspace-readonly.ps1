# Windows 只读令牌下 libuv 无法创建 Git 子进程。直接从 PowerShell 读取跟踪引用，禁止 fetch。
[CmdletBinding()]
param([ValidateRange(0, 2147483647)][int]$MaxBehindMain = 50)
$ErrorActionPreference = 'Stop'
function Read-GitBaseline {
    $value = & git @args
    if ($LASTEXITCODE -ne 0) { throw "Git baseline command failed: $args" }
    return $value
}
$branch = Read-GitBaseline rev-parse --abbrev-ref HEAD
$upstream = Read-GitBaseline for-each-ref '--format=%(upstream:short)' "refs/heads/$branch"
Write-Output "[freshness] Using local tracking refs only, no fetch ($branch)."
if ($upstream) {
    $behind = [int](Read-GitBaseline rev-list --count "HEAD..$upstream")
    if ($behind -gt 0) { throw "Behind $upstream by $behind commits" }
} else {
    Write-Warning "No upstream configured for $branch"
}
if (Read-GitBaseline for-each-ref '--format=%(refname)' refs/remotes/origin/main) {
    $ahead = [int](Read-GitBaseline rev-list --count origin/main..HEAD)
    $behind = [int](Read-GitBaseline rev-list --count HEAD..origin/main)
    Write-Output "[freshness] origin/main ahead $ahead, behind $behind"
    if ($behind -gt $MaxBehindMain) {
        if ($ahead -eq 0) { throw "Baseline exceeds threshold $MaxBehindMain" }
        Write-Warning "Diverged from origin/main by more than $MaxBehindMain commits"
    }
} else {
    Write-Warning "No origin/main tracking ref"
}
