# Maatwerk-server

De server achter Maatwerk in de browser (`revue.vtk.be/maatwerk`): inloggen, de shows en hun sporen, Beheer.
Het rekenwerk (vertragen, mixen, EQ) gebeurt in de browser van het bandlid; de server bewaart en serveert enkel.

- **Inloggen** met Google, via het gedeelde pakket `revue-login` (zoals Shiften). Binnen mag: wie in Shiften in de
  werkgroep Muziek zit (Maatwerk vraagt het bij het inloggen aan Shiften), wie op de lijst van **Beheer → Toegang**
  staat, en de beheerders.
- **Beheer → Pakketten**: een pakket uit de desktop-app (**Pakket maken…**) uploaden, in stukken van 4 MB met een
  voortgangsbalk; een stuk dat mislukt wordt opnieuw geprobeerd, en een afgebroken upload gaat verder als je
  hetzelfde bestand opnieuw kiest. De server controleert het,
  pakt het uit en zet de sporen om naar Opus (±25 MB per nummer in plaats van ±90 MB in FLAC). Een nieuwer pakket
  van dezelfde show vervangt het vorige; het originele pakket blijft downloadbaar voor de desktop-app.
- **De webapp** zelf komt uit de release van dezelfde versie (`maatwerk-web-<versie>.tar.gz`, gebouwd door GitHub
  Actions).

```
config/      instellingen (alles via .env), urls, asgi
accounts/    gebruikers, toegangslijst, wie mag binnen (access.py), de vraag aan Shiften (shiften.py)
library/     shows, pakketten, nummers; processing.py: nakijken, uitpakken, Opus; views.py: de webapp en haar data
core/        logboek, middleware (cross-origin isolation, login), bestanden streamen (files.py)
deploy/      entrypoint, update.sh, maatwerk.site (proxy)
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
(`/beheer/`).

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
   3 GB toe. Staat er vóór die proxy nog een andere (van VTK) met een lagere grens, dan kan je een pakket ook op de
   server zelf toevoegen:
   ```bash
   cp "Revue 2027.maatwerkpakket" data/     # data/ is /data in de container
   docker compose exec web python manage.py add_package "/data/Revue 2027.maatwerkpakket" --door jij@vtk.be
   ```

- **`web`** (poort 8007) migreert bij het opstarten en maakt de beheerders uit `INITIAL_BEHEERDERS` aan.
- **`worker`** verwerkt geüploade pakketten (ffmpeg), met hoogstens twee cores: de server is gedeeld.
- **Logs**: `docker compose logs web worker`. Het logboek (logins, weigeringen, uploads) staat in **Beheer → Logboek**.

### Bijwerken

Na een nieuwe release van Maatwerk: `server/deploy/update.sh` (of `update.sh v0.5.0` voor een bepaalde versie). Het
image neemt altijd de webapp van dezelfde release, dus server en webapp passen bij elkaar.

### Belasting

`scripts/loadtest.py` laat N bandleden tegelijk inloggen, de app openen en een nummer laden (enkel tegen een server
met `DEV_LOGIN=1`). Op de werk-pc (2 workers): 10 en 30 bandleden tegelijk zonder fouten, ±400 MB/s, ±2,5 ms CPU per
MB. Op de server beperkt de netwerklijn: tien bandleden die tegelijk een nieuw nummer openen halen samen ±0,5 GB.
