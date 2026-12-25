@echo off
setlocal
if not defined OPENIDEA_PYTHON if exist "%~d0\anaconda\python.exe" set "OPENIDEA_PYTHON=%~d0\anaconda\python.exe"
if not defined OPENIDEA_PYTHON set "OPENIDEA_PYTHON=python"
"%OPENIDEA_PYTHON%" -I -B -X utf8 "%~dp0.github\release.py" %*
exit /b %errorlevel%
