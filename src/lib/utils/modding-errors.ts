import { t, type Language } from "../i18n";

// Backend errors are English; the ones users meet often get an Italian source string.
const knownErrors: Record<string, string> = {
  "Stop the game before changing its installation": "Chiudi il gioco prima di modificarne l'installazione.",
  "Mods are already being downloaded for this profile": "È già in corso un download di mod per questo profilo.",
  "Download cancelled": "Download annullato.",
  "Game status cannot be verified. Playtime is paused until the check works again": "Il tempo di gioco è in pausa finché il controllo non torna a funzionare.",
  "The mod catalog of this game is not available yet. Try again in a moment": "Il catalogo delle mod di questo gioco non è ancora disponibile. Riprova tra poco.",
  "The mod loader of this game is not in the mod catalog": "Il loader di mod di questo gioco non è presente nel catalogo mod.",
  "Mods are being changed in the active mod profile. Wait for it to finish and launch again": "Le mod del profilo attivo sono in fase di modifica. Attendi il termine e avvia di nuovo.",
  "The active mod profile has no BepInEx loader. Install BepInExPack in the profile first": "Il profilo mod attivo non ha BepInEx. Installalo dal gestore delle mod o scegli Vanilla per avviare senza mod.",
  "The config file changed on disk; reload it": "Il file è cambiato sul disco: ricaricalo prima di salvare.",
  "Config file would be larger than 2 MiB": "Il file è troppo grande per essere salvato.",
  "The link is not a web address": "Il collegamento non è un indirizzo web.",
  "The mod cache is being cleared. Wait for it to finish and try again": "La cache delle mod è in fase di eliminazione. Attendi il termine e riprova.",
  "The profile is being changed by another operation": "Il profilo è in uso da un'altra operazione.",
};

// Errors carrying a name; the first group fills the Italian `{0}`.
const knownPatterns: [RegExp, string][] = [
  [/^(.+?) already exists in the game folder and was not installed by Legio\b/, "{0} è già nella cartella del gioco e non è stato installato da Legio. Spostalo o rimuovilo per avviare con le mod."],
  [/^A mod profile named "(.*)" already exists\.?$/, "Esiste già un profilo chiamato \"{0}\". Scegli un altro nome."],
  [/^The mod catalog could not be downloaded: (.+)$/, "Impossibile scaricare il catalogo delle mod: {0}"],
  [/^These mods could not be found, so the profile was not changed: (.+)$/, "Il profilo non è stato modificato perché queste mod non sono state trovate: {0}"],
  [/^(.+?) is not a mod and cannot be installed\b/, "{0} non è una mod e non si può installare."],
];

export function describeModdingError(message: string, selected?: Language): string {
  const trimmed = message.trim();
  const known = knownErrors[trimmed.replace(/\.$/, "")];
  if (known !== undefined) return t(known, selected);
  for (const [pattern, translation] of knownPatterns) {
    const match = pattern.exec(trimmed);
    if (match !== null) return t(translation, selected, [match[1]]);
  }
  return message;
}
