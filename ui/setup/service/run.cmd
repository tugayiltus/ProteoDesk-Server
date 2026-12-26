@echo off
%~d0
cd "%~dp0"
set nssm="%cd%\nssm"
cd ..

%nssm% install proteodesk-%1 "%cd%\bin\%1.exe"

%nssm% set proteodesk-%1 DisplayName proteodesk-%1
%nssm% set proteodesk-%1 Description ProteoDesk %1 server
%nssm% set proteodesk-%1 Start SERVICE_AUTO_START

%nssm% set proteodesk-%1 ObjectName LocalSystem
%nssm% set proteodesk-%1 Type SERVICE_WIN32_OWN_PROCESS

%nssm% set proteodesk-%1 AppThrottle 1000
%nssm% set proteodesk-%1 AppExit Default Restart
%nssm% set proteodesk-%1 AppRestartDelay 0

%nssm% set proteodesk-%1 AppStdout "%cd%\logs\%1.out"
%nssm% set proteodesk-%1 AppStderr "%cd%\logs\%1.err"

%nssm% start proteodesk-%1