@echo off
chcp 65001 >nul
cd /d "%~dp0"

set PY=py
where py >nul 2>nul || set PY=python

if "%~1"=="" (
    %PY% recorder.py --status
    echo.
    echo Steam Launch Options ^(recommended - zero idle overhead^):
    echo   pyw "%~dp0recorder.py" --launch %%command%%
    echo.
    echo Manual commands: recorder_ctl.bat [status^|session^|start^|stop^|install^|uninstall]
    pause
    exit /b 0
)

%PY% recorder.py --%~1
pause
