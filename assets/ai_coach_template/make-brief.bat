@echo off
chcp 65001 >nul
cd /d "%~dp0"

set PY=py
where py >nul 2>nul || set PY=python

if "%~1"=="" (
    set OPTS=--new --clip --out brief-latest.md
) else (
    set OPTS=%* --clip --out brief-latest.md
)

%PY% ac_brief.py %OPTS%
if errorlevel 1 goto fail

echo.
pause
exit /b 0

:fail
echo.
echo [FAIL] Could not generate the brief.
echo        Check that Python works and KovaaK's stats directory is readable.
echo.
pause
exit /b 1
