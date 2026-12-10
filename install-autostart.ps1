<#
.SYNOPSIS
    Регистрация автозапуска mailnotify при входе пользователя через Task Scheduler.

.DESCRIPTION
    Создаёт задачу планировщика, которая запускает демон mailnotify при входе
    текущего пользователя в систему. Пути к исполняемому файлу и конфигу
    передаются параметрами скрипта.

    Учётная запись подбирается автоматически: сначала «ДОМЕН\пользователь»,
    при неудаче — просто «пользователь» (для Microsoft-аккаунтов и доменных
    учётток формат может отличаться).

    Примеры:
    .\install-autostart.ps1 -ExePath "C:\mailnotify\target\release\mailnotify.exe" -ConfigPath "C:\mailnotify\config.toml"
    .\install-autostart.ps1 -Uninstall

.PARAMETER ExePath
    Путь к mailnotify.exe.

.PARAMETER ConfigPath
    Путь к config.toml.

.PARAMETER TaskName
    Имя задачи в планировщике (по умолчанию MailNotify).

.PARAMETER Uninstall
    Удалить задачу вместо регистрации.

.NOTES
    Рабочим каталогом задачи задаётся каталог с исполняемым файлом:
    файл лога (settings.log_file) создаётся там же. Перед регистрацией
    проверяется записываемость этого каталога.
#>

[CmdletBinding()]
param(
    [string]$ExePath,
    [string]$ConfigPath,
    [string]$TaskName = "MailNotify",
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"

if ($Uninstall) {
    $task = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($null -ne $task) {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
        Write-Host "Задача '$TaskName' удалена."
    } else {
        Write-Host "Задача '$TaskName' не найдена — удалять нечего."
    }
    return
}

if ([string]::IsNullOrWhiteSpace($ExePath) -or [string]::IsNullOrWhiteSpace($ConfigPath)) {
    throw @"
Укажите -ExePath и -ConfigPath. Пример:
  .\install-autostart.ps1 -ExePath 'C:\mailnotify\target\release\mailnotify.exe' -ConfigPath 'C:\mailnotify\config.toml'
"@
}
if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw "Исполняемый файл не найден: $ExePath"
}
if (-not (Test-Path -LiteralPath $ConfigPath -PathType Leaf)) {
    throw "Файл конфигурации не найден: $ConfigPath"
}

$exeFull = (Resolve-Path -LiteralPath $ExePath).ProviderPath
$cfgFull = (Resolve-Path -LiteralPath $ConfigPath).ProviderPath
$exeDir = Split-Path -Path $exeFull -Parent

# Рабочий каталог задачи — каталог с exe; там создаётся файл лога.
# Проверяем записываемость (например, для Program Files это не так).
$probePath = Join-Path $exeDir ".mailnotify-write-probe"
try {
    Set-Content -LiteralPath $probePath -Value "probe" -ErrorAction Stop
    Remove-Item -LiteralPath $probePath -Force -ErrorAction SilentlyContinue
    Write-Host "Каталог exe записываем: OK"
} catch {
    Write-Warning -Message ("Каталог '{0}' не записываем: файл лога (settings.log_file) может не сохраниться. " +
        "Рассмотрите перенос exe в записываемый каталог или измените settings.log_file." -f $exeDir)
}

$action = New-ScheduledTaskAction -Execute $exeFull -Argument "-c `"$cfgFull`"" -WorkingDirectory $exeDir
$settings = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -StartWhenAvailable `
    -RestartCount 3 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -ExecutionTimeLimit (New-TimeSpan -Seconds 0) `
    -MultipleInstances IgnoreNew

# Триггер ограничиваем входом ТЕКУЩЕГО пользователя: вариант «-AtLogOn»
# без -User (вход любого пользователя) требует прав администратора.
# Формат учётки может не совпасть с реальным (Microsoft-аккаунт/домен) —
# при неудаче повторяем с «коротким» именем.
$accounts = @("$env:USERDOMAIN\$env:USERNAME", $env:USERNAME) | Select-Object -Unique
$registeredAccount = $null
$registerError = $null
foreach ($account in $accounts) {
    try {
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $account
        $principal = New-ScheduledTaskPrincipal -UserId $account -LogonType Interactive -RunLevel Limited
        Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Force -ErrorAction Stop | Out-Null
        $registeredAccount = $account
        $registerError = $null
        break
    } catch {
        $registerError = $_
    }
}
if ($null -eq $registeredAccount) {
    throw "Не удалось зарегистрировать задачу '$TaskName': $($registerError.Exception.Message)"
}

Write-Host "Задача '$TaskName' зарегистрирована: автозапуск при входе в систему."
Write-Host "  Учётная запись:   $registeredAccount"
Write-Host "  Исполняемый файл: $exeFull"
Write-Host "  Конфигурация:     $cfgFull"
Write-Host "  Рабочий каталог:  $exeDir (там появится файл лога)"
Write-Host ""
Write-Host "Полезные команды:"
Write-Host "  Проверить задачу:  Get-ScheduledTask -TaskName $TaskName"
Write-Host "  Запустить сейчас:  Start-ScheduledTask -TaskName $TaskName"
Write-Host "  Удалить задачу:    .\install-autostart.ps1 -Uninstall"