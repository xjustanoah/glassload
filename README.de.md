# GlassLoad

Download-Manager für Windows mit Glas-Oberfläche, geschrieben in Rust. Er übernimmt Downloads aus dem Browser, lädt sie mit mehreren Verbindungen gleichzeitig und kann auch Torrents.

[English](README.md)

![GlassLoad](docs/screenshot.de.png)

## Loslegen

1. `GlassLoad.exe` von der Seite [Releases](../../releases) laden und starten. Es ist eine einzelne Datei ohne Installation. Weil sie nicht signiert ist, kann Windows beim ersten Start warnen.
2. Links unten auf **Browser verbinden** klicken und den drei Schritten folgen. Das geht mit Brave, Edge und Chrome.
3. Erweiterungen anderer Download-Manager ausschalten, sonst streiten sich beide um jeden Download.

Nach dem Verschieben der `.exe` die App einmal von Hand starten, damit der Browser sie wiederfindet.

## Was die App kann

- HTTP und HTTPS mit bis zu 32 Verbindungen pro Datei, Pause und Fortsetzen, auch nach einem Neustart
- Torrents: Magnet-Links und `.torrent`-Dateien
- Warteschlange, Tempolimit, Suche, Filter nach Dateityp
- Designs: Glas, Dunkel, Hell, wie Windows; dazu Durchsichtigkeit und Akzentfarbe
- Deutsch und Englisch, umschaltbar in den Einstellungen. Beim ersten Start gilt die Sprache von Windows, die Browser-Erweiterung richtet sich nach der App.

| Taste | Wirkung |
|---|---|
| Strg+V | Links aus der Zwischenablage hinzufügen |
| Strg+N | Neuer Download |
| Strg+F | Suchen |
| Leertaste | Anhalten oder fortsetzen |
| Enter | Öffnen |
| Entf | Entfernen |

## Gut zu wissen

- **Schließen** legt die App in den Infobereich neben der Uhr, Downloads laufen weiter. Ganz beenden: Rechtsklick auf das Symbol dort, dann **Beenden**.
- **Der Browser gibt nur ab, was klappt.** Die App prüft jeden Link erst selbst. Geht er nur im Browser (Einmal-Links, manche Formulare), lädt der Browser wie gewohnt weiter.
- **Cookies** gehen nur an die App auf diesem PC und werden nie gespeichert. Ein angehaltener Download von einer Seite mit Anmeldung kann nach einem App-Neustart deshalb „Zugriff verweigert“ melden. Dann im Browser neu starten.
- **Torrents** laden während des Downloads auch hoch, und andere Teilnehmer sehen deine IP-Adresse. Nach Abschluss wird nicht weiter verteilt.
- **Glas** braucht in Windows „Transparenzeffekte“ (Einstellungen > Personalisierung > Farben). Ist das Fenster nicht im Vordergrund, kann Windows eine einfarbige Fläche zeigen.
- Liste und Einstellungen liegen in `%APPDATA%\GlassLoad`.

Wie man die App selbst baut, steht in der [englischen README](README.md#building-from-source).
