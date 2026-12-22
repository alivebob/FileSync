$vc='C:\Program Files (x86)\Microsoft Visual Studio\2017\WDExpress\VC\Tools\MSVC\14.16.27023'
$sdk='C:\Program Files (x86)\Windows Kits\10'
$env:Path="$vc\bin\Hostx86\x64;$vc\bin\Hostx86\x86;$sdk\bin\10.0.17763.0\x64;$env:Path"
$env:LIB="$vc\lib\x64;$sdk\Lib\10.0.17763.0\ucrt\x64;$sdk\Lib\10.0.17763.0\um\x64"
$env:INCLUDE="$vc\include;$sdk\Include\10.0.17763.0\ucrt;$sdk\Include\10.0.17763.0\um;$sdk\Include\10.0.17763.0\shared"
$env:CC="$vc\bin\Hostx86\x64\cl.exe"
$env:CXX=$env:CC
$env:INCLUDE+=";$sdk\Include\10.0.17763.0\winrt"
