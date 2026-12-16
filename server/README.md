# Maatwerk-server

De server achter Maatwerk in de browser (`revue.vtk.be/maatwerk`): inloggen, de shows en hun sporen, Beheer.
Het rekenwerk (vertragen, mixen, EQ) gebeurt in de browser van het bandlid; de server bewaart en serveert enkel.

- **Inloggen** met Google, via het gedeelde pakket `revue-login` (zoals Shiften). Binnen mag: wie in Shiften in een
  werkgroep van **Beheer → Toegang** zit (Maatwerk vraagt het bij het inloggen aan Shiften, en daarna elke dag
  opnieuw), wie op de lijst van personen daar staat, en de beheerders. Een werkgroep of persoon kan een einddatum
  ("tot en met") krijgen; de gebruikerslijst toont per persoon langs waar die binnenkwam ("via Muziek", "via de
  lijst (tot 15 maart)"). Beheerder ben je enkel per persoon, nooit via een werkgroep. De werkgroepen beginnen bij
  de eerste start met `SHIFTEN_WERKGROEPEN` uit `.env` (standaard `muziek`); daarna beslist Beheer. Kent Shiften
  `/api/werkgroepen/`, dan kies je een werkgroep uit een lijst; een oudere Shiften: typ de korte naam.
- **Beheer → Status**: vrije schijfruimte, de verwerking (wachtend, bezig, mislukt), of Shiften nu antwoordt (en hoe
  snel), de laatste nachtelijke back-up, de laatste problemen uit het logboek, hoeveel mensen Maatwerk gebruikten
  (laatste 5 minuten, vandaag, laatste 7 dagen: enkel aantallen) en welke versie draait sinds wanneer.
- **Beheer → Pakketten**: een pakket uit de desktop-app (**Pakket maken…**) uploaden, in stukken van 4 MB met een
  voortgangsbalk; een stuk dat mislukt wordt opnieuw geprobeerd, en een afgebroken upload gaat verder als je
  hetzelfde bestand opnieuw kiest. De server controleert het,
  pakt het uit en zet de sporen om naar Opus (met de zes sporen van 0.7 ±40–65 MB per nummer, naargelang de
  extra's van de zang; een nummer met de vier sporen van Demucs ±25 MB). Elk spoor maar één keer: een spoor dat
  niet veranderde, neemt een nieuw pakket over van het vorige (`data/a/`, op de sha256 van het bestand; een mp3
  zoals ze is), zodat bandleden enkel opnieuw downloaden wat veranderde; wat geen bewaard pakket meer gebruikt,
  verdwijnt. Een pakket "zonder audio" bevat geen enkel geluidsbestand (ook de extra's van de zang niet): de server
  neemt elk bestand enkel over als een volledig pakket precies dat bestand al naar `data/a/` bracht, anders weigert
  hij het ("'<titel>': spoor bas staat nog niet online: upload een volledig pakket (met audio)."). Een nieuwer pakket
  van dezelfde show vervangt het vorige; het originele pakket blijft downloadbaar voor de desktop-app. Per pakket
  staat wat er veranderde tegenover het vorige (nieuw, weg, titel, secties, maatrooster, notities, audio per nummer;
  de app toont het op het startscherm), en per show een premièredatum voor het aftellen.
- **Beheer → Meldingen**: wat bandleden met "Probleem melden" of "Idee voorstellen" doorstuurden, en de
  crashmeldingen van de app (dezelfde crash één keer, met hoe vaak). Open eerst; opgelost zetten, een notitie,
  verwijderen. Het tabblad toont hoeveel er nieuw zijn sinds je laatste bezoek.
- **Beheer → Statistieken**: anoniem (per sessie, nooit wie), per week en per maand; een getal pas vanaf 5 sessies,
  en wat over mensen gaat pas vanaf 3 mensen.
- **Beheer → Versie**: welke versie draait, de nieuwere releases met hun tekst, en een knop om bij te werken
  (zie Bijwerken). Op Pakketten staat "Nieuwe versie X beschikbaar" zodra er een is.
- **Opkuis**: de `worker` ruimt elke dag (na 03:00, vóór de back-up) op: sessies van de statistieken na 90 dagen
  (maandtotalen blijven), ingelogde toestellen na een jaar zonder bezoek, gebruikte of verlopen inloglinks, en het
  logboek, de crashmeldingen en `data/reports/` na een jaar.
- **De webapp** zelf komt uit de release van dezelfde versie (`maatwerk-web-<versie>.tar.gz`, gebouwd door GitHub
  Actions).

```
config/      instellingen (alles via .env), urls, asgi
accounts/    gebruikers, toegangslijst, wie mag binnen (access.py), de vraag aan Shiften (shiften.py)
library/     shows, pakketten, nummers; processing.py: nakijken, uitpakken, Opus; views.py: de webapp en haar data
core/        logboek, middleware (cross-origin isolation, login), bestanden streamen (files.py), back-up (backup.py),
             de dagelijkse opkuis (retention.py), de privacypagina, Beheer → Versie (updates.py, beheer.py)
eigen/       ieders eigen gegevens uit de browserversie (api/ik, api/eigen), Mijn gegevens
meldingen/   problemen, ideeën en crashes (api/melding), Beheer → Meldingen
stats/       anonieme statistieken (api/statistiek), Beheer → Statistieken
deploy/      entrypoint, update.sh, install-updater.sh (Beheer → Versie), maatwerk.site (proxy)
scripts/     loadtest.py
```

## Lokaal draaien

Nodig: [uv](https://docs.astral.sh/uv/), toegang tot de privérepo `VTKRevue/revue-login` (je eigen GitHub-sleutel),
ffmpeg, en een build van de webapp (`scripts/web-build.sh` in de hoofdmap).

```bash
cd server
uv sync
export DEBUG=1 DEV_LOGIN=1 INITIAL_BEHEERDERS=jij@vtk.be WEB_DIR=<map van scripts/web-build.sh>
uv run python manage.py migrate && uv run python manage.py ensure_beheerders
uv run python manage.py run_worker &          # verwerkt geüploade pakketten
uv run gunicorn config.asgi:application -k uvicorn_worker.UvicornWorker -b 127.0.0.1:8000
uv run pytest                                  # tests
```

Open <http://localhost:8000>, kies **Ontwikkelaar: inloggen als…**, en upload een pakket in **Beheer**
(`/beheer/`). Wat Maatwerk over jou bewaart: **Mijn gegevens** (`/mijn-gegevens/`, je naam rechtsboven); de
privacyverklaring staat op `/privacy/`.

## In productie

### Eén keer

1. **Google**: dezelfde OAuth-client als Shiften, met redirect-URI
   `https://revue.vtk.be/maatwerk/accounts/google/login/callback/`.
2. **Shiften**: een lange willekeurige sleutel (`python -c "import secrets; print(secrets.token_urlsafe(40))"`) als
   `MAATWERK_API_KEY` in de `.env` van Shiften en als `SHIFTEN_API_KEY` in die van Maatwerk. Herstart Shiften.
3. **revue-login**: de Docker-build haalt het met de deploy key die Shiften al gebruikt (`~/.ssh/revue-login`);
   zet hetzelfde pad als `REVUE_LOGIN_DEPLOY_KEY` in de `.env`.
4. **Opstarten**, als de eigenaar van de map:
   ```bash
   git clone https://github.com/VTKRevue/maatwerk.git && cd maatwerk/server
   cp .env.example .env           # vul SECRET_KEY, GOOGLE_*, INITIAL_BEHEERDERS, SHIFTEN_API_KEY, REVUE_LOGIN_DEPLOY_KEY in
   mkdir data && sudo chown 10001:10001 data   # de app draait als uid 10001
   deploy/update.sh               # de nieuwste release: bouwen en starten
   ```
5. **Proxy**: kopieer `deploy/maatwerk.site` naar `server-proxy/config/` en herstart de proxy. Het laat uploads tot
   5 GB toe. Staat er vóór die proxy nog een andere (van VTK) met een lagere grens, dan kan je een pakket ook op de
   server zelf toevoegen:
   ```bash
   cp "Revue 2027.maatwerkpakket" data/     # data/ is /data in de container
   docker compose exec web python manage.py add_package "/data/Revue 2027.maatwerkpakket" --door jij@vtk.be
   # de worker verwerkt het; het commando wacht tot het online staat (--niet-wachten: meteen terug)
   ```

- **`web`** (poort 8007) migreert bij het opstarten en maakt de beheerders uit `INITIAL_BEHEERDERS` aan.
- **`worker`** verwerkt geüploade pakketten (ffmpeg), met hoogstens twee cores: de server is gedeeld.
- **Logs**: `docker compose logs web worker`. Het logboek (logins, weigeringen, uploads) staat in **Beheer → Logboek**.
  Een snel overzicht (schijf, verwerking, Shiften, back-up, problemen): **Beheer → Status**.

### Bijwerken

Na een nieuwe release van Maatwerk: `server/deploy/update.sh` (of `update.sh v0.5.0` voor een bepaalde versie). Het
image neemt altijd de webapp van dezelfde release (nagekeken met de `SHA256SUMS.txt` van die release), dus server en
webapp passen bij elkaar. Het script neemt de nieuwste tag waarvan de release al klaar is en bouwt eerst het nieuwe
image (lukt dat niet, dan blijft de vorige versie gewoon draaien). Wordt er nog een pakket verwerkt, dan wacht het
daarna tot de worker klaar is (hoogstens 15 minuten; daarna gaat het toch verder en begint de worker dat pakket na de
update opnieuw). Vlak voor het de nieuwe versie start, bewaart het de database in `data/backup/` (30 dagen, de twee
nieuwste altijd), en zet het de vorige versie met die kopie terug als de nieuwe niet gezond opstart. Werk de server
bij vóór je een pakket van een nieuwere app uploadt: een pakket van 0.7 vraagt een server van 0.7. Er loopt altijd
maar één update tegelijk.

**Vanuit Beheer → Versie** (beheerders): de pagina toont welke versie draait, de nieuwste release en de releasetekst
van elke nieuwere, met een knop **Bijwerken naar vX.Y.Z**. De app zelf krijgt nooit git of Docker: ze legt enkel een
vraag in `data/update/request`, en een systemd-unit op de server voert `update.sh --if-asked` uit. Eén keer
installeren, als root:

```bash
sudo server/deploy/install-updater.sh     # maatwerk-update.path en maatwerk-update.service
journalctl -fu maatwerk-update            # volgen
```

Het script neemt enkel een tag `vX.Y.Z` aan die nieuwer is dan wat draait en waarvan de release de browserversie
heeft (al de rest wordt geweigerd en gelogd; terug naar een oudere versie kan enkel met de hand), en werkt bij als de
eigenaar van de map, net zoals met de hand: dezelfde back-up en hetzelfde terugzetten. In `data/update/` leest en
schrijft root niets zelf: dat doet het als de eigenaar van `data/` (uid 10001, met `setpriv`).
Hoe het ging (bezig, bijgewerkt, mislukt) en het logboek staan in `data/update/status` en `data/update/update.log`;
Beheer → Versie toont ze. Geheimen heeft het niet nodig. Zegt de pagina "Geen antwoord van de server", dan draait de
unit niet (`systemctl status maatwerk-update.path`). Ongedaan maken:
`sudo systemctl disable --now maatwerk-update.path && sudo rm /etc/systemd/system/maatwerk-update.*`.
Een server op 0.7.1 of ouder kent `--if-asked` nog niet: werk die één keer met de hand bij en installeer dan de unit.

**Na de update naar 0.7.0** moet het eerste
pakket van een show een volledig pakket zijn (met audio): de pakketten van vóór de update blijven hun eigen
bestanden serveren tot ze verdwijnen, maar een pakket "zonder audio" kan er niets van overnemen.

### Back-ups

- **Elke nacht** (de `worker`, na 03:00 Brusselse tijd): een kopie van de databank in
  `data/backup/nacht-JJJJMMDD.sqlite3`, gemaakt met SQLite's eigen back-up (klopt ook terwijl de app schrijft). De
  veertien nieuwste blijven. Mislukt het (schijf vol, rechten), dan staat dat in **Beheer → Logboek** en in
  `docker compose logs worker`; de worker probeert het een uur later opnieuw.
- **Bij elke update**: `update.sh` bewaart `data/backup/maatwerk-<tijd>-voor-<versie>.sqlite3`: 30 dagen (de twee
  nieuwste altijd, voor het terugzetten; hoogstens tien).
  De twee soorten raken elkaar niet.
- De databank bevat de gebruikers, de toegang, het logboek en ieders eigen gegevens (de pakketten en sporen staan
  ernaast in `data/packages/` en zitten er niet in). Deze kopieën staan op dezelfde schijf: ze zijn voor "een update
  of een fout ging mis", de maandelijkse back-up van de hele server blijft nodig.

**Terugzetten** (alles sinds die kopie gaat verloren):

```bash
cd maatwerk/server
docker compose stop web worker
cp -p data/maatwerk.sqlite3 data/maatwerk-kapot.sqlite3  # voor de zekerheid
cp -p data/backup/nacht-20270314.sqlite3 data/maatwerk.sqlite3
rm -f data/maatwerk.sqlite3-wal data/maatwerk.sqlite3-shm
docker compose start web worker
```

Na het terugzetten staan ieders eigen gegevens (kopieën van nummers, EQ-presets, …) op de stand van die kopie. Wat
iemand sindsdien aan een bestaand item veranderde, gaat niet verloren: zijn browser ziet dat de server terugging
(een lagere versie; de server geeft nooit twee keer dezelfde versie, ze komen uit de klok) en zet zijn eigen tekst er
stil weer op. Wat sinds de kopie *nieuw* op de server kwam (een nummer dat iemand voor het eerst aanpaste), ontbreekt
erin, maar de browsers die het hebben zetten het er ook stil weer op (de app wist zelf nooit iets op de server, dus
"weg op de server" betekent voor hen "de server ging terug"). Alleen wat in geen enkele browser meer staat, is weg.

Wat de browserversie doorstuurt (crashmeldingen, "Metingen doorsturen" met `?debug=1`) staat in
`data/reports/report-<maand>.jsonl`, met wie het stuurde (een jaar bewaard); crashmeldingen staan ook in Beheer →
Meldingen, schermafbeeldingen bij meldingen in `data/meldingen/`.

### Belasting

`scripts/loadtest.py` laat N bandleden tegelijk inloggen, de app openen en een nummer laden (enkel tegen een server
met `DEV_LOGIN=1`). Op de werk-pc (2 workers): 10 en 30 bandleden tegelijk zonder fouten, ±400 MB/s, ±2,5 ms CPU per
MB. Op de server beperkt de netwerklijn: tien bandleden die tegelijk een nieuw nummer openen halen samen ±0,5 GB.
