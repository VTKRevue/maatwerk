# Maatwerk: handleiding

Maatwerk helpt je om een nummer uit te schrijven: je hoort het trager, in een lus, per instrument apart, en je
ziet altijd in welke maat je zit. Wie de partituren voor de revue klaarzet, stuurt je een **pakket** met de
nummers: de opname, de losse sporen (zang, drums, bas, gitaar, piano en de rest), het maatrooster en de secties.
Jij opent het en kan meteen beginnen.

Je hebt nooit met Transcribe! of een gelijkaardig programma gewerkt? Geen probleem: begin bij "Een pakket
openen" en "Afspelen en vertragen". De rest lees je als je het nodig hebt.

## Installeren

### Windows (10 of 11)

1. Download `maatwerk-…-windows-x86_64.zip` (de link krijg je van wie je het pakket stuurt, of via de melding
   "Nieuwe versie beschikbaar").
2. Klik met de rechtermuisknop op de zip → **Alles uitpakken…**. Kies een map, bijvoorbeeld
   `Documenten\Maatwerk-programma`.
3. Open die map en dubbelklik op **`Maatwerk.exe`**.
4. Windows kent het programma nog niet en toont misschien een blauw venster ("Windows heeft uw pc beschermd").
   Klik op **Meer info** en dan op **Toch uitvoeren**. Dat hoeft maar één keer.

Tip: klik met de rechtermuisknop op `Maatwerk.exe` → **Vastmaken aan Start** of **Snelkoppeling maken**, dan
vind je het makkelijker terug. Laat de mappen `analysis` en `soundfonts` naast `Maatwerk.exe` staan.

In deze eerste Windows-versie zitten nog niet: het mini-venster, de mediatoetsen en de globale sneltoetsen. Zelf
sporen scheiden (de analyse, zie "Zelf een nummer analyseren") is op Windows nog experimenteel.

### Linux (ook Arch, Fedora, Ubuntu, …)

1. Download `maatwerk-…-linux-x86_64.tar.gz`.
2. Pak het uit en installeer, in een terminal:

   ```bash
   tar xzf maatwerk-*-linux-x86_64.tar.gz
   ```

   Ga dan in de map die erbij kwam en start `./install.sh`.

   Alles komt in je eigen map (`~/.local`); je hebt geen beheerderswachtwoord nodig.
3. Start **Maatwerk** uit het menu van je bureaublad, of typ `maatwerk` in een terminal.

Een nieuwe versie installeer je op dezelfde manier: de nieuwe uitpakken en `./install.sh` opnieuw starten.
Of in één keer, met `scripts/update-linux.sh` uit deze repository: het kijkt welke versie de laatste is, downloadt
ze enkel als ze nieuwer is dan de jouwe, controleert de download en installeert ze op dezelfde plaats:

```bash
curl -fsSL https://raw.githubusercontent.com/VTKRevue/maatwerk/main/scripts/update-linux.sh | bash
```

Daarna Maatwerk sluiten en opnieuw starten.

## Een pakket openen

Een pakket is één bestand dat eindigt op **`.maatwerkpakket`**, bijvoorbeeld `Revue 2027.maatwerkpakket`.

1. Start Maatwerk. De eerste keer zie je het startscherm met de knop **Openen…**.
2. Kies het pakket.
3. Maatwerk vraagt waar het de nummers mag zetten (standaard `Documenten/Maatwerk`). Klik **Uitpakken**.
   Dat gebeurt één keer; daarna werk je in die map.
4. Het project gaat open.

Een ander nummer kiezen: klik op de titel bovenaan ("▾ 01. Rosanna — Toto"). Je krijgt de lijst van de
nummers in de volgorde van de show.

De volgende keer dat je Maatwerk start, ga je verder waar je was: hetzelfde project en nummer.

**Een nieuwere versie van het pakket** (bijvoorbeeld met een verbeterd rooster) open je op dezelfde manier.
Maatwerk herkent het project en vraagt of het mag **bijwerken**. Wat van jou is (je loops, markers, de mixer,
de snelheid, je gekoppelde partituur) blijft staan.

## Zelf een nummer analyseren

Met een pakket heb je dit niet nodig: de sporen, het rooster en de extra's (reverb uit, lead en backing) zitten
erin. Open je zelf een nummer (een mp3, wav of flac via ☰ → **Openen…**), dan kan Maatwerk de maten tellen en de
sporen scheiden. Daarvoor zijn eerst extra onderdelen nodig.

1. Open het nummer. Bovenaan verschijnt "Analyse op deze computer: eenmalig installeren" met de knop **Analyse
   installeren…** (en **Niet nu**).
2. Klik **Analyse installeren…**. Maatwerk vraagt eerst **"Hoe wil je de sporen scheiden?"**:
   - **goed: 6 sporen (ook gitaar en piano)**: zang, drums, bas, gitaar, piano en de rest. Het beste resultaat,
     maar traag: ±1 uur per nummer op een laptop. ±2,0 GB downloaden, ±2,8 GB op de schijf.
   - **snel: 4 sporen (zang, drums, bas, rest)**: ±15 minuten per nummer. ±0,7 GB downloaden, ±1,5 GB op de
     schijf.

   Je keuze kan je later wijzigen in **Instellingen…** → "Sporen scheiden" (daar staat ook "snelst: 4 sporen,
   minder goed"); een model dat nog niet gebruikt werd, wordt dan bij het volgende scheiden eerst gedownload.
3. Daaronder: **"Onderdelen voor de analyse downloaden?"** met hoeveel. Pas als je op **Downloaden en
   installeren** klikt, wordt er iets gedownload. Liever later? Klik **Annuleren** of **Niet nu**; het menu (☰) en
   de Instellingen bieden het later opnieuw aan.
4. Het downloaden en installeren duurt enkele minuten; je ziet de voortgang bovenaan. Daarna komt er per
   geanalyseerd nummer nog ±150 MB bij.
5. Vanaf dan telt Maatwerk bij elk nieuw nummer eerst de maten (±1–2 minuten) en scheidt het daarna de sporen, op
   de achtergrond: afspelen blijft gewoon werken. Stoppen kan via ☰ → **Analyse stoppen**. Open je intussen een
   ander nummer, dan gaat dat voor; kom je terug, dan begint het scheiden opnieuw.
6. Opnieuw nodig? ☰ → **Rooster opnieuw bepalen…** telt de maten opnieuw uit de opname en vervangt je rooster,
   ook als je het bewerkt hebt (Ctrl + Z brengt het vorige terug). ☰ → **Sporen opnieuw scheiden…** maakt de
   sporen opnieuw, met het model uit de Instellingen; de oude blijven tot de nieuwe klaar zijn. Reverb uit en
   lead/backing van dat nummer verdwijnen dan; je kan ze daarna opnieuw toevoegen. Beide vragen eerst.

**Reverb uit en lead/backing toevoegen** (bij een nummer waarvan Maatwerk zelf de sporen scheidde, niet bij een
map met losse sporen): ☰ → **Sporen…**, onder het kopje **"Voor de band (gaat mee in het pakket)"**:

- **Reverb uit toevoegen…** rekent de zang zonder galm uit: ±30–40 minuten op een laptop (±12 minuten op een
  snelle pc). De eerste keer downloadt Maatwerk daarvoor nog ±0,9 GB.
- **Zang splitsen in lead en backing…** splitst de zang: ±1 uur op een laptop (±25 minuten op een snelle pc). De
  eerste keer nog ±0,2 GB downloaden.

Beide vragen eerst, lopen op de achtergrond en zeggen het als ze klaar zijn. Daarna staat op die plaats een
vinkje: **Reverb uit aanbieden** (het knopje "reverb uit" op de zangstrook) en **Lead en backing tonen** (het
smalle pijltje ▸ rechts op de zangstrook, met de faders "Lead" en "Backing"). Na het toevoegen staan die vinkjes
aan (reverb uit zelf staat nog uit: je zet het aan wanneer je wil). Vink je ze uit, dan verdwijnen het knopje of
lead en backing, voor jou
en voor wie een pakket van je krijgt: maak je zelf een pakket voor de band, dan beslis je met die vinkjes per
nummer wat de band krijgt. Bij een nummer uit een pakket staat dit kopje er niet: daar besliste wie het pakket
maakte.

Alles staat in de datamap van Maatwerk: op Windows `%LOCALAPPDATA%\maatwerk`, op Linux `~/.local/share/maatwerk`.

Op Windows is de analyse nog **experimenteel**: ze is daar nog niet getest. Werkt iets niet, meld het via ☰ →
**Probleem melden…**.

## De schermen

- **Bovenbalk.** Links het **menu** (de drie streepjes): openen, rooster, loops, partituur, instellingen,
  "Probleem melden…". Dan de titel (de nummerlijst), de knoppen om af te spelen, de **loopknop** (met ▾ voor de
  loop-opties), de **klik** (metronoom), de **snelheid**, de **toonhoogte** ("Toon"), het **opdrachtveld** en
  rechts waar je bent: "maat 63 · tel 3" en de tijd.
- **Tijdlijn** in het midden. Van boven naar onder: de strook **LOOPS** (je bewaarde loops), de liniaal met de
  **maatnummers**, de **secties** (Intro, Verse 1, Chorus, …) en de **markers**. De verticale lijn is de
  afspeellijn. Scrollen = in- en uitzoomen; slepen in het onderste deel = verschuiven.
- **Mixer** onderaan: per spoor (zang, drums, bas, gitaar, piano, rest; bij sommige nummers enkel zang, drums,
  bas en rest) een schuifregelaar, **M** (dempen) en **S** (solo: enkel dit spoor), een knopje voor
  stereo/mono/links/rechts en een EQ. Rechts de klik en het totaal (master). Op de zangstrook staan soms nog
  **reverb uit** en **▸ lead en backing** (zie "Reverb uit, lead en backing").
- **Klavier** (toets **P**): klik op een toets om de toon te horen. Erboven zie je welke tonen er in een spoor
  klinken: de sterkste staan in het oranje, met hun naam. Kies links welk spoor.
- **Notities en markers** rechtsonder, naast de mixer (in een klein venster: menu → "Notities en markers…").
  Bovenaan de **notities** van wie het pakket maakte (bijvoorbeeld "maat 52 is een halve maat"). Daaronder je
  eigen **markers**: klik = erheen springen.

## Afspelen en vertragen

- **Spatie** = afspelen of pauzeren. Klik in de tijdlijn om ergens heen te springen.
- **Pijltjes ← →** = een maat terug of vooruit; met Shift een tel.
- **Pijltjes ↑ ↓** = 5 % sneller of trager (met Shift 1 %). Je kan ook dubbelklikken op de snelheid en een
  getal typen. De toonhoogte blijft gewoon juist.
- **Toonhoogte**: "Toon" in de bovenbalk, of Ctrl + ↑ ↓ (een halve toon; met Shift 10 cent). Handig als het
  nummer voor de revue in een andere toonaard staat.
- **Een maat opzoeken**: typ gewoon het maatnummer (bijvoorbeeld `63`) en Enter. Het opdrachtveld gaat vanzelf
  open.
- **Klik** (metronoom): toets **K**. Shift + K kiest de tikken ertussen (8sten, triolen, 16den).
- **Eén instrument beter horen**: klik op **S** bij dat spoor (solo), of Alt + 1, 2, 3, … voor het eerste,
  tweede, derde spoor. Alt + 0 zet alles terug aan.

## Reverb uit, lead en backing

Bij sommige nummers geeft wie het pakket maakte twee extra's mee op de zangstrook. Ze laden mee met het nummer,
dus ze werken meteen.

- **reverb uit** (het kleine knopje naast stereo/mono, onder het EQ-lampje): de zang zonder galm. Handig bij
  nummers met veel reverb, om de woorden of de melodie beter te horen. Het knopje licht op als het aan staat; klik
  nog eens om de gewone zang terug te krijgen. Volume, EQ, dempen en solo van de zang werken gewoon verder.
- **▸ lead en backing** (het smalle pijltje rechts op de zangstrook, naast de schuifregelaar): de zang apart als
  **Lead** (de hoofdzang) en **Backing** (de achtergrondzang). Klik erop en de zangstrook wordt breder, met twee
  smalle schuifregelaars erbij, elk met een eigen volume, **M** en **S**: bijvoorbeeld enkel de backing horen, of
  de lead stiller zetten. Het pijltje (nu ◂) klapt ze weer dicht. De zangfader blijft het volume van de zang als
  geheel; EQ en reverb uit gelden voor beide. Een bolletje op het pijltje zegt dat er bij lead of backing iets
  niet op standaard staat, ook als ze dichtgeklapt zijn. Alt + 0 zet ook hun M en S terug uit.

Staan ze er niet, dan heeft het nummer ze niet. Zelf toevoegen kan bij een nummer dat je zelf analyseert (zie
"Zelf een nummer analyseren").

## Loops

Een loop is een stuk dat steeds opnieuw speelt, zodat je het rustig kan uitschrijven.

- **Sleep in de liniaal** (de strook met de maatnummers) over de maten die je wil. De loop klikt vast op de
  maatstrepen.
- Of **typ** `63-66` en Enter: maat 63 tot en met 66.
- Of druk **Shift + L**: de loop wordt de sectie waar je nu bent.
- **L** zet de loop aan of uit. **Enter** begint opnieuw vooraan de loop.
- **[** en **]** schuiven de loop een maat terug of vooruit; Ctrl + [ en ] maken hem een maat korter of langer.
- Met **▾** naast de loopknop kies je een **voorloop** (een of twee maten vroeger beginnen), een **count-in**
  (een maat klikken vooraf) of een **pauze** tussen de herhalingen.
- **Bewaren**: Ctrl + L. Je bewaarde loops staan in de strook LOOPS boven de tijdlijn; klik erop om ze terug te
  halen.
- Staat de balk "Rooster bewerken" open (**G**), dan verschuift slepen in de liniaal de tellen. Maak dan een loop
  door te slepen in de strook LOOPS.

## Secties en maten

- De **secties** (Intro, Verse, Chorus, …) staan onder de maatnummers. Klik op een sectie om erheen te springen,
  dubbelklik om ze te loopen. Ctrl + ← → springt naar de vorige of volgende sectie.
- Je typt ook de naam: `chorus 2` en Enter springt naar het tweede refrein.
- Zelf een sectie zetten: **M** op de maat waar ze begint, en een naam typen.
- **Markers** zijn je eigen opmerkingen op een precies moment: **Shift + M** (ook tijdens het spelen), tekst
  typen, Enter. Ze staan in de lijst rechtsonder.

## Het rooster nakijken en bewerken

Het **rooster** zijn de maten en tellen die je in de tijdlijn ziet. Wie het pakket maakte, heeft het normaal al
nagekeken. Zie je toch iets vreemds, bijvoorbeeld een maatnummer dat niet klopt met de partituur:

- **Klopt de nummering niet**: ga naar de maat, typ `=43` en Enter. Die maat heet dan maat 43 en de rest
  schuift mee.
- **Valt tel 1 verkeerd**: druk **G** (de balk "Rooster bewerken" gaat open onder de tijdlijn) en schuif tel 1
  met de toetsen **,** en **.** een tel vroeger of later. **Esc** of "Klaar" sluit de balk.
- **Wat de streepjes in de liniaal zijn** (met die balk open): de **witte** streepjes zijn het rooster zelf, wat
  de klik speelt (een langer wit streepje is tel 1, ook op de maatstreep). Een wit streepje met een **oranje
  voetje** onderaan is een tel die je kan verslepen. Een wit streepje zonder voetje (bijvoorbeeld de halve tellen
  bij ×2) schuift mee als de tellen ernaast verschuiven. De regel onder de knoppen van de balk zegt het ook.
- **Staat een tel net naast de muziek**: sleep zijn oranje voetje. De witte tel en de klik gaan mee; hij komt
  precies waar je loslaat, en klikt enkel vast op een aanslag die vlak in de buurt ligt. Hou **Alt** ingedrukt om
  hem vrij te zetten. Een tel blijft tussen de tel ervoor en de tel erna: sleep je verder, dan stopt hij er net
  voor. Zoom in als de streepjes te dicht op elkaar staan. In een doorgetrokken stuk (of een vertraging) worden
  de tellen van dat stuk gewone tellen zodra je er een versleept; de andere tellen blijven staan.
- **Meer tijd tussen twee tellen** (een fermate, een adempauze): hou **Ctrl** ingedrukt terwijl je de tel na die
  ruimte sleept. Die tel en alle tellen erna schuiven evenveel op; enkel de ruimte ervoor wordt groter (of
  kleiner, naar links), alle andere afstanden blijven zoals ze waren. Naast de lijn zie je hoeveel tijd erbij
  komt ("+0,50 s") of eraf gaat ("−0,12 s"). Secties, markers en loops na die tel schuiven mee.
- **Een geleidelijke vertraging of versnelling** (ritardando): zet de afspeelpositie op de tel 1 waar het nieuwe
  tempo landt en kies in de balk **Meer…** → **Vertraging/versnelling tot hier…** (of rechtsklik op die plek in
  de liniaal). Je kiest vanaf welke maat het tempo verandert; de tellen worden geleidelijk langer of korter tot de
  laatste maatstreep precies op dat punt valt.
- **Wat er onder de streepjes staat**: de blauwe stipjes zijn de slagen uit het drumspoor (een volle stip laag =
  kick, een ringetje hoger = snare of tom), de groene vorm is hoe zeker Maatwerk van elke tel is (hoog en smal =
  zeker). Versleep enkel tellen die duidelijk naast een slag liggen; een tel klikt vast op een stipje dat vlak in
  de buurt ligt.
- Alles is ongedaan te maken met **Ctrl + Z**.

Twijfel je? Laat het rooster zoals het is en zet een marker ("maat 52 klopt niet?"), en vraag het aan wie het
pakket maakte.

## Een lege MuseScore-partituur en de MIDI laten meespelen

**Lege partituur**: menu → **Lege partituur maken…**. Maatwerk maakt een MuseScore-partituur met de bezetting
van de band, alle maten (met hun maatsoort), het tempo en de sectienamen. Maat 63 in Maatwerk is dan maat 63 in
MuseScore. De toonaard en de herhalingen zet je zelf in MuseScore. De partituur wordt meteen aan het nummer
gekoppeld.

Maatwerk heeft MuseScore 4 nodig om er een `.mscz` van te maken. Op Windows vindt het MuseScore vanzelf (als het
op de gewone plaats geïnstalleerd is). Op Linux, of als het niet lukt: menu → **Instellingen…** →
"MuseScore-commando", en klik op **Testen**. Lukt het niet, dan krijg je een MusicXML-bestand, dat MuseScore ook
opent.

**MIDI meespelen**: menu → **MIDI meespelen…** → "Uit de gekoppelde partituur". Wat je in MuseScore schreef,
speelt dan mee met de opname, op dezelfde snelheid. Kies **samen** (tegelijk) of **afwisselend** (in een loop:
eerst de opname, dan jouw partituur, dan weer de opname, …). Zo hoor je snel waar je partituur afwijkt. Bewaar
je de partituur opnieuw in MuseScore, klik dan op **Opnieuw laden**.

## Sneltoetsen

De nuttigste. Druk **?** voor het volledige overzicht; daar kan je ze ook zelf aanpassen ("Aanpassen…").

| Toets | Wat het doet |
|---|---|
| Spatie | afspelen / pauze |
| Enter | terug naar het begin van de loop (of waar je startte) en spelen |
| ← / → | maat terug / vooruit (met Shift: een tel) |
| Ctrl + ← / → | vorige / volgende sectie |
| ↑ / ↓ | 5 % sneller / trager (met Shift: 1 %) |
| Ctrl + ↑ / ↓ | toonhoogte een halve toon hoger / lager (met Shift: 10 cent) |
| cijfers typen | opdrachtveld: `63` = naar maat 63, `63-66` = loop, `chorus 2`, `70%` |
| L | loop aan / uit |
| Shift + L | loop = de sectie waar je bent |
| [ / ] | loop een maat terug / vooruit (met Shift: de lengte van de loop) |
| Ctrl + L | de loop bewaren |
| K | klik aan / uit (Shift + K: de tikken ertussen) |
| Shift + M | marker op de afspeelpositie |
| Alt + 1 … 9 | solo op spoor 1 … 9 (Alt + 0: alles terug aan) |
| Ctrl + Z | ongedaan maken (Ctrl + Shift + Z: opnieuw) |

Verder: **P** = klavier, **E** = EQ-paneel, **G** = rooster bewerken, **Esc** = sluiten.

## Probleem melden

Loopt er iets mis? Menu → **Probleem melden…**. Maatwerk bewaart een **diagnoserapport** (een tekstbestand
in `Documenten/Maatwerk`) en zegt waar het staat. Daarna kan je:

- **Toon rapport**: de map met het rapport opent. Stuur het bestand door naar wie je het pakket stuurde, en zeg wat
  je deed en wat er gebeurde.
- **Issue openen op GitHub**: je browser opent een formulier met al een paar vragen ingevuld. Beschrijf wat je
  deed en wat er gebeurde, en **sleep het rapport in dat venster**. Daarvoor heb je een (gratis) GitHub-account
  nodig.

Het rapport bevat geen audio, wel bestandsnamen en paden van je computer (zoals de naam van je gebruikersmap).

## Nieuwe versies

Maatwerk kijkt hoogstens één keer per dag op GitHub of er een nieuwe versie is. Is die er, dan zie je
rechtsboven **"Nieuwe versie … beschikbaar"**: **Downloaden** opent de downloadpagina, **Later** verbergt de
melding tot er nog een nieuwere is. Niet gewenst? Menu → **Instellingen…** → "Op nieuwe versies controleren"
uitvinken.
