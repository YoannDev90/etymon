# Ouverture paresseuse des index de bundles

## Intention

Chaque commande paie ~43 ms à l'ouverture du store sur `rust-lang/cargo`
(202 122 objets) alors que le binaire démarre en 4,7 ms et qu'un dépôt d'un
commit répond en 3 ms. `diff HEAD HEAD` — zéro travail — prend 48 ms. L'objectif
est de battre git sur chaque opération utilisateur : `status` 30 ms, `diff` 2 ms,
`commit` 15 ms, `log --oneline` 200 ms.

## Mesure de départ

| opération | git | etymon |
|---|---|---|
| `status` | 30 ms | 97–159 ms |
| `diff HEAD~1 HEAD` | 2 ms | 48 ms |
| `diff HEAD HEAD` | — | 48 ms |
| `log --oneline` | 200 ms | 559 ms |
| `commit` 1 ligne | 15 ms | 122–230 ms |

## Cause

`BundleIndex::load` lit chaque `.idx` entier (15,8 Mo pour 202 122 entrées à
78 octets), vérifie un BLAKE3 sur tout le contenu, décode les 202 122 entrées en
`Vec<Entry>`, re-trie, et `Bundles::rebuild` fusionne tout dans un second vecteur
trié de 202 122 entrées. Une commande qui consulte deux objets paie les 202 122.

## Approches

1. **`Vec<u8>` brut + bsearch** : lire l'index sans le décoder, chercher dans les
   octets. Simple, zéro `unsafe`, mais `fs::read` de 15,8 Mo et son allocation
   restent 5–8 ms.
2. **mmap + bsearch en place** (retenue) : mapper le fichier, valider l'en-tête
   et une passe légère (ordre strictement croissant, types connus), chercher par
   dichotomie dans les octets mappés. Aucune allocation, aucun parcours complet.
3. **Index fusionné persisté** : écrire un index unique trié à chaque écriture de
   bundle. Plus complexe, et ne règle pas le parcours au chargement.

## Décisions

- Le **checksum de l'index est différé** : `verify_checksum` est appelé par
  `fsck`, pas par l'ouverture. Un index corrompu reste détecté à la lecture, car
  chaque objet est re-haché après décodage ; le checksum est un diagnostic, pas
  la garantie d'intégrité.
- L'ordre et les types sont validés à l'ouverture (~2 ms) : une recherche
  dichotomique sur un index non trié rendrait des réponses fausses sans erreur.
- `Bundles::merged` disparaît : la recherche interroge chaque index. Trois
  bundles coûtent trois dichotomies, et les identifiants sont uniformes, donc
  aucun index ne peut être écarté. L'import fera ~400 000 recherches de plus :
  mesuré, et accepté au nom des 43 ms rendus à chaque commande.
- `memmap2` est ajouté, avec une dérogation `unsafe` documentée : les index sont
  écrits par `atomic_write_relaxed` (renommage), donc jamais modifiés en place —
  un mapping reste valide même si un autre processus remplace le fichier.

## Critères

- `diff HEAD HEAD` sur cargo : de 48 ms à moins de 10 ms.
- `status`, `commit`, `log` baissent d'au moins 30 ms chacun.
- `fsck` vérifie toujours les checksums d'index et les signale.
- Aucun changement de format sur disque.
