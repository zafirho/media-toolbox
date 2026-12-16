MEDIA TOOLBOX - video, audio and file tools for Windows 10/11
==============================================================

START
  Double-click MediaToolbox.exe. Nothing to install.
  The first time, Windows SmartScreen may warn "Windows protected your PC":
  click "More info" -> "Run anyway".

DEPENDENCIES
  - ffmpeg (needed by almost every module).
    On the "Home & dependencies" page there is an "Install ffmpeg (winget)" button.
    Or download "ffmpeg-release-essentials.zip" from https://www.gyan.dev/ffmpeg/builds/
    and copy ffmpeg.exe and ffprobe.exe next to MediaToolbox.exe (or into an "ffmpeg\bin" folder).
  - ExifTool (optional, only for the advanced metadata editor in "File dates & metadata").
    Button "Install ExifTool (winget)" on the Home page, or https://exiftool.org
  - VB-Audio Virtual Cable (only for "Virtual microphone"): https://vb-audio.com/Cable/
  - Colorization model (only for "Colorize"): already in models\colorization_eccv16.onnx.

MODULES
  Video:  Convert & compress, Merge videos & photos, Brighten video, Colour check & fix,
          Colorize (AI), Repair broken videos, Extract sharp frames, Explorer thumbnails
  Audio:  Virtual microphone
  Files:  Set file dates, HAR extractor

TIPS
  - Drag files straight onto the window.
  - Ctrl + / Ctrl - change the text size, Ctrl 0 resets it. Language and light/dark theme
    are in Settings (bottom left).
  - Settings and crash reports: %LOCALAPPDATA%\MediaToolbox

Like it? Support the project: https://ko-fi.com/zafirho
