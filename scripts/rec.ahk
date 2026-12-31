; AutoHotkey v2 example. Adjust the path to wherever rec.exe lives.
#SingleInstance Force

+F9::Run '"C:\Tools\rec\rec.exe" toggle'   ; picker -> setup bar -> recording -> stop/save
+F10::Run '"C:\Tools\rec\rec.exe" full'     ; monitor under cursor -> setup bar -> recording
+F11::Run '"C:\Tools\rec\rec.exe" stop'     ; setup bar: cancel; recording: stop + save
+F12::Run '"C:\Tools\rec\rec.exe" pause'    ; pause/resume recording
+F8::Run '"C:\Tools\rec\rec.exe" abort'     ; discard active recording
