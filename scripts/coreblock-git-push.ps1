#requires -version 5.1
<#
    CoreBlock - tek adimda commit + push.

    Kullanim (tek tik): depo kokundeki "!GIT-PUSH.bat"
    Elle: powershell -NoProfile -ExecutionPolicy Bypass -File scripts\coreblock-git-push.ps1

    Istege bagli parametreler:
      -Message "mesaj"   Commit mesajini onceden verir (sormaz).
      -Remote origin     Hedef remote (varsayilan: origin).
      -Branch master     Hedef dal (varsayilan: aktif dal).
      -NoConfirm         Sonunda "Enter'a bas" beklemez; sorulari da atlar.

    Davranis:
      - Depo kokunu betigin konumundan bulur (normal klon ve worktree icin calisir).
      - Silinen dosyalar dahil tum degisiklikleri sahnelenir (git add -A).
      - Commit mesaji bos gecerse zaman damgali varsayilan mesaj kullanilir.
      - Ilk push'ta upstream (origin/<dal>) otomatik kurulur.
      - Commit edilecek degisiklik yoksa yalnizca bekleyen commit'leri gonderir.
#>
[CmdletBinding()]
param(
    [string]$Message,
    [string]$Remote = "origin",
    [string]$Branch,
    [switch]$NoConfirm
)

$ErrorActionPreference = "Continue"

function Write-Step {
    param([Parameter(Mandatory = $true)][string]$Text)
    Write-Host "`n$Text" -ForegroundColor Cyan
}

function Write-Ok {
    param([Parameter(Mandatory = $true)][string]$Text)
    Write-Host $Text -ForegroundColor Green
}

function Write-Note {
    param([Parameter(Mandatory = $true)][string]$Text)
    Write-Host $Text -ForegroundColor DarkGray
}

function Write-Warn {
    param([Parameter(Mandatory = $true)][string]$Text)
    Write-Host "[UYARI] $Text" -ForegroundColor Yellow
}

function Stop-Script {
    param(
        [Parameter(Mandatory = $true)][string]$Text,
        [int]$Code = 1
    )
    Write-Host "[HATA] $Text" -ForegroundColor Red
    if (-not $NoConfirm) {
        Read-Host "Kapatmak icin Enter'a bas"
    }
    exit $Code
}

function Get-GitInfo {
    param([Parameter(Mandatory = $true)][string[]]$Arguments)
    $captured = & git @Arguments 2>$null
    $code = $LASTEXITCODE
    $text = (@($captured) | ForEach-Object { "$_" }) -join "`n"
    return [pscustomobject]@{
        Code = $code
        Text = $text.Trim()
    }
}

function Invoke-GitChecked {
    param([Parameter(Mandatory = $true)][string[]]$Arguments)
    & git @Arguments
    if ($LASTEXITCODE -ne 0) {
        Stop-Script ("git " + ($Arguments -join " ") + " basarisiz oldu (cikis kodu: $LASTEXITCODE).")
    }
}

function Resolve-CommitMessage {
    if (-not [string]::IsNullOrWhiteSpace($Message)) {
        return $Message.Trim()
    }

    $default = "chore: guncelleme " + (Get-Date -Format "yyyy-MM-dd HH:mm")
    if ($NoConfirm) {
        return $default
    }

    $answer = Read-Host "commit [$default]"
    if ([string]::IsNullOrWhiteSpace($answer)) {
        return $default
    }
    return $answer.Trim()
}

# --- Depo kokunu ve on kosullari dogrula -------------------------------------

if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    Stop-Script "git bulunamadi. Git for Windows kurulu ve PATH'te mi?"
}

$scriptDirectory = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $MyInvocation.MyCommand.Path }
$repoRoot = Split-Path -Parent $scriptDirectory

Write-Host "CoreBlock - commit + push" -ForegroundColor White
Write-Note "Depo: $repoRoot"

if (-not (Test-Path -LiteralPath (Join-Path $repoRoot ".git"))) {
    Stop-Script "Depo kokunde .git bulunamadi: $repoRoot"
}

Set-Location -LiteralPath $repoRoot
if (-not $?) {
    Stop-Script "Depo kokune girilemedi: $repoRoot"
}

$inside = Get-GitInfo -Arguments @("rev-parse", "--is-inside-work-tree")
if ($inside.Code -ne 0 -or $inside.Text -ne "true") {
    Stop-Script "Bu klasor bir git calisma agaci degil: $repoRoot"
}

if ([string]::IsNullOrWhiteSpace($Branch)) {
    # Ilk commit oncesi (unborn HEAD) dahil dal adini verir; detached ise basarisiz olur.
    $symbolic = Get-GitInfo -Arguments @("symbolic-ref", "--quiet", "--short", "HEAD")
    if ($symbolic.Code -eq 0 -and $symbolic.Text) {
        $Branch = $symbolic.Text
    }
    else {
        $head = Get-GitInfo -Arguments @("rev-parse", "--abbrev-ref", "HEAD")
        if ($head.Code -eq 0 -and $head.Text -and $head.Text -ne "HEAD") {
            $Branch = $head.Text
        }
        else {
            Stop-Script "HEAD ayrik (detached) durumda. Once bir dala gec: git switch <dal>"
        }
    }
}

$remoteUrl = Get-GitInfo -Arguments @("remote", "get-url", $Remote)
if ($remoteUrl.Code -ne 0) {
    Stop-Script "Remote '$Remote' tanimli degil. Once: git remote add $Remote <repo-url>"
}

Write-Note "Dal   : $Branch"
Write-Note "Remote: $Remote ($($remoteUrl.Text))"

# Yarim kalmis merge/rebase varsa kazara commit atmayi engelle.
$gitDir = (Get-GitInfo -Arguments @("rev-parse", "--git-dir")).Text
$pendingMarkers = @()
foreach ($marker in @("MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply")) {
    if (Test-Path -LiteralPath (Join-Path $gitDir $marker)) {
        $pendingMarkers += $marker
    }
}
if ($pendingMarkers.Count -gt 0) {
    Write-Warn ("Tamamlanmamis git islemi var: " + ($pendingMarkers -join ", ") + ". Once merge/rebase/cherry-pick'i bitir veya iptal et.")
    if (-not $NoConfirm) {
        $answer = Read-Host "Yine de devam edilsin mi? (e/H)"
        if ($answer -notmatch "^(e|E|y|Y)") {
            Stop-Script "Islem kullanici tarafindan durduruldu." 0
        }
    }
}

# --- Degisiklikleri goruntule -------------------------------------------------

Write-Step "[1] Degisiklikler"
$statusInfo = Get-GitInfo -Arguments @("status", "--short")
if ($statusInfo.Text) {
    Write-Host $statusInfo.Text
}
$statusLines = @($statusInfo.Text -split "`n" | Where-Object { $_ -and $_.Trim() })
$hasChanges = $statusLines.Count -gt 0

if (-not $hasChanges) {
    Write-Note "Calisma agaci temiz."
}

# --- Sahnele ve commit et -----------------------------------------------------

if ($hasChanges) {
    Write-Step "[2] git add -A"
    Invoke-GitChecked -Arguments @("add", "-A")

    $staged = Get-GitInfo -Arguments @("diff", "--cached", "--quiet")
    if ($staged.Code -eq 0) {
        Write-Warn "Sahnelenecek degisiklik kalmadi (dosyalar .gitignore ile yok sayiliyor olabilir)."
    }
    else {
        Write-Step "[3] git commit"
        $commitMessage = Resolve-CommitMessage
        Invoke-GitChecked -Arguments @("commit", "-m", $commitMessage)
    }
}

# --- Gonderilecek commit var mi? ---------------------------------------------

$branchRef = "$Remote/$Branch"
$aheadInfo = Get-GitInfo -Arguments @("rev-list", "--count", "$branchRef..$Branch")
$hasUpstreamRef = $aheadInfo.Code -eq 0
$aheadCount = if ($hasUpstreamRef) { [int]$aheadInfo.Text } else { -1 }

if (-not $hasChanges -and $hasUpstreamRef -and $aheadCount -le 0) {
    Write-Ok "`n[TAMAM] Gonderilecek commit yok. Depo zaten guncel."
    if (-not $NoConfirm) {
        Read-Host "Kapatmak icin Enter'a bas"
    }
    exit 0
}

# --- Push --------------------------------------------------------------------

Write-Step "[4] git push -> $Remote $Branch"
$hasUpstream = (Get-GitInfo -Arguments @("rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}")).Code -eq 0
$pushArguments = if ($hasUpstream) { @("push", $Remote, $Branch) } else { @("push", "-u", $Remote, $Branch) }

& git @pushArguments
if ($LASTEXITCODE -ne 0) {
    Write-Host "[HATA] git push basarisiz oldu (cikis kodu: $LASTEXITCODE)." -ForegroundColor Red
    Write-Host "Olasi nedenler:" -ForegroundColor Yellow
    Write-Host "  - Kimlik dogrulama/token: git credential manager veya GitHub token'ini kontrol et."
    Write-Host "  - Uzak dal ileride: once 'git pull --rebase $Remote $Branch' calistir, sonra tekrar dene."
    Write-Host "  - Ag/proxy erisimi: baglantiyi kontrol et."
    if (-not $NoConfirm) {
        Read-Host "Kapatmak icin Enter'a bas"
    }
    exit 1
}

# --- Ozet --------------------------------------------------------------------

Write-Step "[5] Ozet"
& git log -1 --oneline
& git status --short --branch | Select-Object -First 1

Write-Ok "`n[TAMAM] Degisiklikler $Remote/$Branch dalina gonderildi."
if (-not $NoConfirm) {
    Read-Host "Kapatmak icin Enter'a bas"
}
