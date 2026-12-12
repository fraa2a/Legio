# Interventi UI/UX rimanenti

Questo documento raccoglie le parti del piano di audit che restano da completare dopo gli interventi presenti nel branch `feat/launcher-ui-ux` fino al commit `6173a23`. Il branch include card gioco condivise, miglioramenti a Home e Libreria, impostazioni più adattive, gestione del movimento ridotto, indicatori di download e altre correzioni trasversali.

## Priorità 1: rifinitura visiva e accessibilità

### Contrasto e temi

- Misurare il contrasto sui colori effettivamente compositati, soprattutto su copertine luminose, sfondi personalizzati, superfici trasparenti e popup.
- Verificare chiaro, scuro, OLED, alto contrasto e combinazioni personalizzate di trasparenza e sfondo.
- Correggere soltanto i casi misurati che compromettono la leggibilità di testo, badge, azioni o indicatori di focus.
- Verificare che i badge semantici restino leggibili su tutti i temi e gli artwork.

### Tipografia e icone

- Completare la mappatura dei ruoli tipografici per titoli pagina, sezioni, card, metadati e valori numerici.
- Uniformare peso e dimensione delle icone nelle superfici equivalenti.
- Controllare l'allineamento ottico delle icone, incluso il simbolo Play.
- Verificare l'ordine visivo e l'ordine DOM nelle viste strette e in RTL.

### Superfici e bordi

- Rivedere raggi concentrici, bordi strutturali ed elevazione in dialoghi, pannelli e menu.
- Eliminare contenitori annidati ridondanti quando non aiutano a distinguere gruppi o azioni.
- Controllare le copertine con angoli quadrati e arrotondati, mantenendo il ritaglio necessario per WebKitGTK.

## Priorità 2: impostazioni e flussi operativi

### Impostazioni

- Verificare le sette categorie Linux e le sei categorie Windows con testo al 120%, traduzioni lunghe e finestra minima.
- Uniformare le righe che svolgono lo stesso ruolo, mantenendo layout dedicati per editor, liste, anteprime e controlli complessi.
- Rivedere la gerarchia e il testo delle azioni distruttive.
- Completare la revisione dei pulsanti di ripristino in tutte le categorie.
- Verificare anteprime e comportamento dello scroll dopo cambi rapidi di categoria o durante il caricamento.

### Download e notifiche

- Verificare che errori persistenti offrano un recupero utile e distinguere gli eventi importanti dagli aggiornamenti frequenti.
- Controllare che il lettore di schermo annunci cambi di fase e risultati senza annunciare ogni aggiornamento percentuale.
- Verificare la coerenza di title bar, sidebar, pagina Download, card gioco e installazione delle mod.
- Confermare che progresso indeterminato e dimensione sconosciuta siano comprensibili nelle varie superfici.

### Store e Mods

- Verificare gli stati delle sorgenti e usare descrizioni distinte solo quando il modello dati consente di identificarli.
- Completare la gerarchia delle azioni nelle schermate Mods.
- Verificare giochi con molte dipendenze, cambi di scheda durante l'installazione e recupero del focus.
- Controllare gli stati vuoti, di caricamento e di errore dello Store e delle Mods.

## Priorità 3: validazione visiva e ambienti

### Matrice grafica

- Acquisire screenshot aggiornati di Home, Libreria, scheda gioco, Store, Download, Mods e Impostazioni.
- Verificare finestre 960×540, 960×640, 1280×720, 1440×900 e ultrawide.
- Controllare libreria vuota, un gioco, molti giochi, artwork mancante e titoli lunghi.
- Provare scala testo 100% e 120%, oltre a zoom 200% come stress test.
- Controllare RTL per layout, etichette, controlli e icone direzionali.

### Interazioni e tecnologie assistive

- Verificare con tastiera, mouse e almeno un lettore di schermo.
- Testare focus, Escape, scorciatoie con dialoghi aperti e ripristino del focus.
- Rivedere le animazioni modificate a velocità ridotta e durante inversioni rapide.
- Eseguire uno smoke test nativo su WebView2 e WebKitGTK. I controlli Chromium con dati simulati non coprono i comportamenti nativi.

## Evoluzioni facoltative

### Controller

Valutare una modalità di navigazione con controller, adatta a Big Picture e dispositivi handheld. Trattarla come un progetto separato con requisiti e verifiche dedicati.

### Schermi ultrawide

Verificare la larghezza di lettura di impostazioni e descrizioni, la distribuzione delle colonne e l'uso della Libreria a larghezze elevate. Evitare di estendere automaticamente ogni superficie.

## Criterio di completamento

Considerare conclusa la revisione quando le verifiche di contrasto, layout, tastiera e movimento sono documentate nelle superfici interessate e non restano difetti riproducibili alle dimensioni e nei temi supportati.

I test esistenti possono essere riutilizzati. Non sono inclusi nuovi test in questo documento.
