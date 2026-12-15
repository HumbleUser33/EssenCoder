# EssenCoder - regenerate the Muxing page's language list.
#
# The source of truth is the bundled mkvmerge itself:
# `mkvmerge --ui-language en --list-languages` prints the full ISO 639
# table (name, ISO 639-3, ISO 639-2, ISO 639-1). The table's rows that
# carry an ISO 639-2 code are the languages a person actually picks for
# a movie track (the ~8300 remaining 639-3 entries are languages no
# subtitle file is named after) - those are kept, sorted by name.
#
# Output: crates/core/assets/languages.tsv, one line per language:
#   <ISO 639-2 code>\t<ISO 639-1 code or empty>\t<English name>
# Generated data, never hand-written (crates/core/src/languages.rs
# embeds and reads it). Re-run after a mkvtoolnix update to pick up
# renamed entries.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\gen-language-list.ps1
#            [-Mkvmerge <path>]   default: target\debug\tools\mkvmerge\mkvmerge.exe
param(
    [string]$Mkvmerge = ''
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Mkvmerge) { $Mkvmerge = Join-Path $root 'target\debug\tools\mkvmerge\mkvmerge.exe' }
if (-not (Test-Path $Mkvmerge)) {
    throw "mkvmerge not found at $Mkvmerge (run cargo build, or pass -Mkvmerge)"
}

# mkvmerge writes UTF-8; read it as such (the PowerShell console would
# mangle the accented language names).
$rawFile = [IO.Path]::GetTempFileName()
cmd /c "`"$Mkvmerge`" --ui-language en --list-languages > `"$rawFile`"" 2>&1
if ($LASTEXITCODE -ne 0) { throw "mkvmerge --list-languages failed (exit $LASTEXITCODE)" }
$lines = [IO.File]::ReadAllLines($rawFile, [Text.Encoding]::UTF8)

$rows = New-Object System.Collections.Generic.List[string]
$seen = [System.Collections.Generic.HashSet[string]]::new()
foreach ($line in $lines) {
    # A data row: "Name<padding> | iso3 | iso2 | iso1" - the header and
    # the "---+---" separator carry no codes.
    $parts = $line -split '\|'
    if ($parts.Count -ne 4) { continue }
    $iso2 = $parts[2].Trim()
    if ($iso2 -notmatch '^[a-z]{3}$') { continue }
    $name = $parts[0].Trim()
    if (-not $name) { continue }
    $iso1 = $parts[3].Trim()
    if ($iso1 -notmatch '^[a-z]{2}$') { $iso1 = '' }
    # One line per 639-2 code (a few names merge into one code; the
    # first name listed wins, matching what a user searches for).
    if (-not $seen.Add($iso2)) { continue }
    $rows.Add("$iso2`t$iso1`t$name")
}
if ($rows.Count -lt 300) {
    throw "only $($rows.Count) languages parsed - the table format changed, refusing to write"
}
# mkvtoolnix itself promises these; if one vanished, the parse is broken.
foreach ($must in @('eng', 'fre', 'ger', 'spa', 'und')) {
    if (-not ($rows | Where-Object { $_.StartsWith("$must`t") })) {
        throw "code $must missing from the parsed list - refusing to write"
    }
}

$rows.Sort([StringComparer]::OrdinalIgnoreCase)
$out = Join-Path $root 'crates\core\assets\languages.tsv'
New-Item -ItemType Directory -Path (Split-Path $out) -Force | Out-Null
[IO.File]::WriteAllLines($out, $rows, (New-Object System.Text.UTF8Encoding($false)))
Remove-Item $rawFile -Force
Write-Host "wrote $($rows.Count) languages to crates\core\assets\languages.tsv"
