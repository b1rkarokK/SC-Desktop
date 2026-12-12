param([string]$PythonSource)
$ErrorActionPreference='Stop'
$repoRoot=Split-Path $PSScriptRoot -Parent
if(-not $PythonSource){$PythonSource=Join-Path $repoRoot '.tools/python/cpython-3.12.14-windows-x86_64-none'}
$PythonSource=(Resolve-Path -LiteralPath $PythonSource).Path
if(-not(Test-Path -LiteralPath (Join-Path $PythonSource 'python.exe'))){throw 'CPython runtime not found'}
$runtimeRoot=Join-Path $repoRoot '.tools/yandex-runtime'
$pythonTarget=Join-Path $runtimeRoot 'python'
New-Item -ItemType Directory -Force $pythonTarget | Out-Null
Get-ChildItem -LiteralPath $PythonSource | ForEach-Object {Copy-Item -LiteralPath $_.FullName -Destination $pythonTarget -Recurse -Force}
& uv pip install --python (Join-Path $pythonTarget 'python.exe') --target (Join-Path $pythonTarget 'Lib/site-packages') -r (Join-Path $repoRoot 'integrations/yandex/requirements.lock')
if($LASTEXITCODE -ne 0){throw 'Yandex dependency installation failed'}
Copy-Item -LiteralPath (Join-Path $repoRoot 'integrations/yandex/bridge.py') -Destination (Join-Path $runtimeRoot 'bridge.py') -Force
& (Join-Path $pythonTarget 'python.exe') -I -B -c 'import importlib.metadata; print("Yandex library runtime:",importlib.metadata.version("yandex-music"))'
if($LASTEXITCODE -ne 0){throw 'Yandex runtime validation failed'}
