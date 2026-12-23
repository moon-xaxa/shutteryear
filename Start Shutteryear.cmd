@echo off
rem Starts Shutteryear. The interface opens in the browser, everything stays on this computer.
setlocal
set "APP=%~dp0prototype\server.py"
where pyw >nul 2>nul && (start "" pyw -3 "%APP%" & exit /b)
where pythonw >nul 2>nul && (start "" pythonw "%APP%" & exit /b)
echo Shutteryear needs Python 3.12 or newer: https://www.python.org/downloads/
echo Shutteryear braucht Python 3.12 oder neuer.
pause
