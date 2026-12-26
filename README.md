# Shutteryear

Sorts a folder full of photos and videos into folders by year and month. Free, works offline, no account.

**[Deutsche Kurzfassung weiter unten](#deutsch)**

You choose a folder and see a preview first. Nothing moves until you click the button, and you can undo a sorting afterwards, even after a restart.

```
Pictures from old phone/            Sorted/
  IMG_0412.JPG                        2021/
  IMG_0412.MOV              →           04 April/
  IMG-20210503-WA0007.jpg               05 May/
  DSC_0088.NEF                        2022/
                                        08 August/
                                      Undated/
                                      Duplicates/
```

> **Early version.** The packages are installed and used automatically on Windows and Linux before each release. On macOS the program is started and its sorting is tested, but nobody has clicked through the window there yet. Keep a backup of your photos, as you should with any program that moves files.

## Download

**[Download the latest version](https://github.com/moon-xaxa/shutteryear/releases/latest)** and choose the file for your computer:

| System | File | First start |
|---|---|---|
| Windows | `…_x64-setup.exe` | Windows warns about an unknown publisher: **More info → Run anyway**. If [Smart App Control](#windows-smart-app-control) is on, it blocks the program. |
| macOS, Intel and Apple chips | `…_universal.dmg` | Drag Shutteryear into Applications and open it. macOS refuses the first time. Then go to **System Settings → Privacy & Security** and click **Open Anyway**. |
| Ubuntu 24.04 or newer, and similar | `…_amd64.deb` | Install it with `sudo apt install ./Shutteryear_*.deb`. |
| Other current Linux systems | `…_amd64.AppImage` | Make the file executable and start it. |

The warnings appear because the program is not signed. Signing costs money every year, and Shutteryear is free. Only download it from this page. `SHA256SUMS.txt` lets you check that a file is complete.

### Without installing: the Python version

It has the same interface, but opens in your browser. It also runs only on your own computer.

1. Install [Python](https://www.python.org/downloads/) 3.12 or newer. Nothing else is needed.
2. Download this project (**Code → Download ZIP**) and unpack it.
3. Double-click `Start Shutteryear.cmd`.

On macOS and Linux, start it with `python3 prototype/server.py`. On some Linux systems the window for choosing a folder needs the package `python3-tk`. Without it, type the folder path instead.

## Which date does it use?

A photo can carry several dates, and some of them are wrong. Shutteryear reads all of them and checks, folder by folder, which ones can be trusted:

1. the capture date stored in the photo or video
2. a date in the file name
3. the change date, but only if it matches the capture dates of the other files in that folder
4. the neighbouring picture numbers: `IMG_0413` was probably taken between `IMG_0412` and `IMG_0414`
5. otherwise the file goes to `Undated`

The preview shows where each date comes from and whether it is certain or estimated. It also warns you about typical traps, such as videos that only carry the day they were converted, or a camera clock that jumped back.

You can also:

- correct a camera clock that was wrong, for example by 351 days
- keep a folder such as `Birthday` together instead of splitting it up
- use certain dates only, or choose your own order
- copy instead of move
- choose between four folder layouts

## What it does with your files

- It never overwrites a file. If a name is taken, the new file gets a number.
- It never deletes a photo. Identical files go to `Duplicates`.
- When you move files to another drive, each file is copied and compared by checksum first. Only then is the original removed.
- It does not change dates or anything else inside your files.
- It does not connect to the internet.
- A Live Photo stays with its video, and a RAW file with its JPG.
- Other files, such as documents, stay where they are.

## Formats

| Type | Formats |
|---|---|
| Photos | JPG, HEIC, HEIF, HIF, AVIF, JXL, PNG, WebP, TIFF, GIF, BMP |
| RAW | DNG, CR2, CR3, NEF, NRW, ARW, RAF, ORF, ORI, RW2, RWL, PEF, SRW, 3FR, GPR |
| Videos | MOV, MP4, M4V, 3GP, AVI, MKV, WebM, MTS, M2TS, MPG, WMV |

MTS and M2TS videos of AVCHD camcorders carry the recording date in the picture stream, and Shutteryear reads it there. For MPG, WMV, GIF and BMP, Shutteryear cannot read a date from the file itself. It uses the file name, the change date or the neighbouring numbers instead.

## Windows Smart App Control

Some Windows 11 computers have **Smart App Control** switched on. It blocks programs that are neither signed nor known to Microsoft, and it has no exceptions for single programs.

The installer is not signed, so Smart App Control will probably block it. The Python version has been run on a computer with Smart App Control switched on, so use that one instead. Please do not switch off Smart App Control just for Shutteryear.

## Known limits

- Undo works after moving, not after copying. After copying, your originals are still in their old place.
- Drives formatted as exFAT, such as many USB sticks, round the change date by up to two seconds.
- Extra information that Windows stores next to a file, such as the "downloaded from the internet" mark, is lost when the file moves to another drive.
- The camera clock correction moves all photos of one camera in one folder by the same amount.

## For developers

| Folder | Content |
|---|---|
| `core` | sorting in Rust, without a window |
| `app` | the window ([Tauri](https://tauri.app)) and the packages |
| `prototype` | the Python version, and `ui/index.html`, the interface of both versions |

```
cargo test                                       (the sorting, needs Python with Pillow to create test files)
cd app && npx @tauri-apps/cli@2.13.1 build       (the packages)
```

The Python version uses only the standard library. Its tests also need [Pillow](https://pypi.org/project/pillow/), and they create all their photos and videos themselves.

```
cd prototype
python -X utf8 test_reader.py
python -X utf8 test_autodate.py
python -X utf8 test_engine.py
python -X utf8 test_server.py
python -X utf8 test_drives.py D:\some\folder     (optional: a folder on another drive)
```

GitHub runs them on Windows, macOS and Linux after every change.

Please do not attach private photos to bug reports. The format, the camera model and the dates you expected are usually enough.

## License

[MIT](LICENSE)

---

## Deutsch

Shutteryear sortiert einen Ordner voller Fotos und Videos nach Jahr und Monat. Es ist kostenlos, läuft ohne Internet und braucht kein Konto. Die Oberfläche gibt es auf Deutsch und Englisch.

**[Neueste Version herunterladen](https://github.com/moon-xaxa/shutteryear/releases/latest)**

- **Windows:** die Datei mit `setup.exe`. Windows warnt vor einem unbekannten Herausgeber: **Weitere Informationen → Trotzdem ausführen**.
- **Mac:** die `.dmg`-Datei. Shutteryear in „Programme“ ziehen und öffnen. Beim ersten Mal lehnt der Mac ab. Dann in **Systemeinstellungen → Datenschutz & Sicherheit** auf **Dennoch öffnen** klicken.
- **Linux:** `.deb` für Ubuntu ab 24.04, sonst das AppImage.

Die Warnungen kommen, weil das Programm nicht signiert ist. Eine Signatur kostet jedes Jahr Geld, und Shutteryear ist kostenlos.

**Ohne Installation:** [Python](https://www.python.org/downloads/) ab Version 3.12 installieren, dieses Projekt über **Code → Download ZIP** herunterladen, entpacken und `Start Shutteryear.cmd` doppelt anklicken. Diese Version öffnet sich im Browser, läuft aber auch nur auf deinem Computer.

**Gut zu wissen:**

- Du siehst zuerst eine Vorschau. Verschoben wird erst, wenn du auf den Knopf klickst. Danach lässt sich alles rückgängig machen.
- Es wird nichts überschrieben und kein Foto gelöscht. Gleiche Dateien kommen nach „Duplikate“.
- Shutteryear prüft in jedem Ordner, welchem Datum man trauen kann, und zeigt an, ob ein Datum sicher oder geschätzt ist.
- Eine falsch gestellte Kamerauhr lässt sich ausgleichen, und Ordner wie „Geburtstag“ können zusammenbleiben.
- Das ist eine frühe Version. Unter Windows und Linux wird sie vor jeder Veröffentlichung automatisch installiert und bedient. Auf dem Mac wird sie nur gestartet, das Sortieren selbst ist dort getestet. Mach vorher eine Sicherung deiner Fotos.

**Smart App Control:** Diese Schutzfunktion von Windows 11 blockiert unbekannte Programme ohne Signatur, also wahrscheinlich auch den Installer. Nimm dann die Python-Version, sie lief auf einem Computer mit eingeschalteter Smart App Control. Schalte die Funktion nicht extra für Shutteryear aus.
