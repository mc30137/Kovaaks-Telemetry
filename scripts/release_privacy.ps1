# Shared by package_release.ps1 and the privacy regression test.
function Get-ReleasePathVariants {
    param([Parameter(Mandatory = $true)][string]$Path)
    $seen = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
    $trimmed = $Path.TrimEnd([char[]]@('\', '/'))
    foreach ($candidate in @($trimmed, $trimmed.Replace('\', '/'), $trimmed.Replace('/', '\'))) {
        if ($candidate -match '^[A-Za-z]:[\\/]') {
            $drive = $candidate.Substring(0, 1)
            foreach ($driveCase in @($drive.ToUpperInvariant(), $drive.ToLowerInvariant())) {
                $variant = $driveCase + $candidate.Substring(1)
                if ($seen.Add($variant)) { $variant }
            }
        } elseif ($candidate -and $seen.Add($candidate)) {
            $candidate
        }
    }
}

function New-ReleaseRustFlags {
    param(
        [string[]]$BaseFlags,
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$CargoHome,
        [Parameter(Mandatory = $true)][string]$UserHome
    )
    $flags = [System.Collections.Generic.List[string]]::new()
    foreach ($flag in $BaseFlags) { if ($flag) { $flags.Add($flag) } }
    # rustc checks the last matching remap first. Cargo and project roots are
    # more specific than the profile root in the normal Windows layout.
    foreach ($root in @(
        @{ Path = $UserHome; Alias = '/build/profile' },
        @{ Path = $CargoHome; Alias = '/build/cargo' },
        @{ Path = $RepoRoot; Alias = '/build/kovaaks-telemetry' }
    ) | Sort-Object { $_.Path.Length }) {
        foreach ($variant in (Get-ReleasePathVariants $root.Path)) {
            $flags.Add('--remap-path-prefix')
            $flags.Add("$variant=$($root.Alias)")
        }
    }
    return ($flags -join [char]31)
}

function Assert-ReleasePrivacy {
    param(
        [Parameter(Mandatory = $true)][string[]]$Files,
        [string[]]$LocalRoots
    )
    $pattern = '(?:[A-Z]:[\\/]+Users[\\/]+|/(?:Users|home)/)[^\\/:\x00\r\n]{1,128}[\\/]'
    $roots = @(
        foreach ($root in $LocalRoots) {
            if ($root) { Get-ReleasePathVariants $root }
        }
    )
    $encoding = [System.Text.Encoding]::GetEncoding(28591)
    foreach ($file in $Files) {
        $bytes = [System.IO.File]::ReadAllBytes($file)
        $raw = $encoding.GetString($bytes)
        # ASCII path characters in UTF-16LE/BE are separated by NUL bytes.
        # Check both representations without logging any embedded paths.
        foreach ($content in @($raw, $raw.Replace([string][char]0, ''))) {
            $leak = [regex]::IsMatch($content, $pattern, 'IgnoreCase,CultureInvariant')
            foreach ($root in $roots) {
                if ($content.IndexOf($root, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
                    $leak = $true
                    break
                }
            }
            if ($leak) {
                throw "Release privacy check failed: $([IO.Path]::GetFileName($file)) contains a local path. No archive was created."
            }
        }
    }
}
