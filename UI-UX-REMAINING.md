# Interventi UI/UX rimanenti

Questo documento raccoglie le parti del piano di audit che restano da completare nel branch `feat/launcher-ui-ux`. Le verifiche e le correzioni di codice per contrasto, tipografia, icone, superfici, RTL, impostazioni, download, notifiche, Store e Mods sono state applicate e verificate con la suite frontend (`check`, `lint`, `test:ui-spec`, `test:a11y`, `test:appearance`, `test:window`, `test:launcher`, `test:catalog`, `test:modding*`, `test:feedback`, `test:visual`, `test:onboarding`, `test:sources`, `test:instances`, `test:i18n`).

## Priorità 3: validazione visiva e ambienti (da eseguire in ambiente nativo)

### Matrice grafica

- Acquisire screenshot aggiornati di Home, Libreria, scheda gioco, Store, Download, Mods e Impostazioni tramite `smoke:app` e `tools/app-smoke/update-screenshots.mjs`.
- Verificare finestre 960x540, 960x640, 1280x720, 1440x900 e ultrawide.
- Controllare libreria vuota, un gioco, molti giochi, artwork mancante e titoli lunghi.
- Provare scala testo 100% e 120%, oltre a zoom 200% come stress test.
- Controllare visivamente RTL per layout, etichette, controlli e icone direzionali.

### Interazioni e tecnologie assistive

- Verificare manualmente con tastiera, mouse e almeno un lettore di schermo (NVDA/Narrator su Windows o Orca su Linux).
- Verificare il comportamento nativo di focus, Escape, scorciatoie con dialoghi aperti e ripristino del focus.
- Rivedere visivamente le animazioni modificate a velocità ridotta e durante inversioni rapide.
- Eseguire uno smoke test nativo su WebView2 e WebKitGTK. I controlli Chromium con dati simulati non coprono i comportamenti nativi.

## Evoluzioni facoltative

### Controller

Valutare una modalità di navigazione con controller, adatta a Big Picture e dispositivi handheld. Trattarla come un progetto separato con requisiti e verifiche dedicati.

### Schermi ultrawide

Verificare la larghezza di lettura di impostazioni e descrizioni, la distribuzione delle colonne e l'uso della Libreria a larghezze elevate. Evitare di estendere automaticamente ogni superficie.

## Criterio di completamento

Considerare conclusa la revisione quando le verifiche visive e assistive su WebView2 e WebKitGTK sono documentate nelle superfici interessate e non restano difetti riproducibili alle dimensioni e nei temi supportati.

I test esistenti possono essere riutilizzati. Non sono inclusi nuovi test in questo documento.
