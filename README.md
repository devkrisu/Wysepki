# Wysepki

Lekka nakładka na Windows 11 w Rust: pasek z wysepkami, wyszukiwarka i Alt+Tab w kolorach tapety.

![Wyszukiwarka, kalendarz i pasek z wysepkami](zdjecia/wysepki.png)

## Obsługa

| Co | Jak |
|---|---|
| Wyszukiwarka | klawisz `Win` albo ikona Start |
| Rachunki | wpisz np. `18% z 240`, Enter kopiuje wynik |
| Przełączanie okien | `Alt+Tab`; litery filtrują, `1-9` skacze, `Del` zamyka okno |
| Podgląd okien | najedź na ikonę aplikacji; klik przełącza, `X` lub środkowy przycisk zamyka |
| Pamięć | klik w RAM: Menedżer zadań z listą według zużycia pamięci |
| Procesor | klik w CPU: Menedżer zadań z wykresem procesora |
| Kalendarz | klik w zegar; kółko zmienia miesiąc, klik w nazwę miesiąca wraca do dziś |
| Sieć i dźwięk | klik w ikony sieci i głośnika: internet, Bluetooth, mikrofon, urządzenia, głośność aplikacji |
| Aplikacje w tle | strzałka po prawej; klik otwiera program, prawy przycisk pokazuje jego menu, a okno zostaje otwarte; zamyka je klik obok |
| Muzyka | klik = pauza, po najechaniu pojawiają się przyciski |
| Głośność | kółko myszy nad zegarem, ikoną głośnika lub muzyką |
| Zużycie AI | klik w iskrę |
| Autostart, zamknięcie | prawy przycisk na pasku (poza ikonami aplikacji) |

W grach i filmach na pełnym ekranie pasek się chowa, a `Win` działa po staremu.

## Stary pasek zadań

Jest tylko ukryty. Na chwilę wyciąga go przycisk „Pokaż stary pasek Windows" w oknie aplikacji w tle
albo prawy przycisk na pasku → „Pokaż zwykły pasek Windows". Zostaje, dopóki kursor jest na dole
ekranu, potem sam się chowa. Na stałe wraca po zamknięciu programu.

## Ograniczenia

- Gdy aktywne jest okno administratora (np. Menedżer zadań), `Win` i `Alt+Tab` działają po staremu,
  a takiego okna nie da się zminimalizować ani zamknąć z paska. Tak Windows chroni te okna.
- Jeśli Menedżer zadań jest już otwarty, klik w RAM lub CPU wyciąga go na wierzch bez zmiany widoku.
  Jego ustawienia są zmieniane tylko na czas działania i wracają po zamknięciu.
- Część programów (np. Spotify) nie zgłasza ikony ponownie, gdy Wysepki startują po nich. Klik otwiera
  wtedy program, a menu pod prawym przyciskiem pojawi się po jego ponownym uruchomieniu. Wystarczy
  zrobić to raz, bo sposób klikania zapisuje się w `zasobnik.txt`.

## Gdyby coś poszło nie tak

    Wysepki.exe --stop      zamyka nakładkę i przywraca pasek Windows
    Wysepki.exe --restore   tylko pokazuje pasek Windows

Drugi, malutki proces `Wysepki.exe` to strażnik: przywraca pasek, jeśli program padnie.

## Kompilacja

    cargo build --release

Gotowy program to `target\release\wysepki.exe`; swoje pliki (`uzycie.txt`, `zasobnik.txt`) zapisuje obok siebie. Wygląd: przyciemnienie `DARK`
i wysokość `H` są na górze `src/bar.rs`, kolory w `src/gfx.rs`.

## Prywatność

Zużycie AI jest liczone z lokalnych logów Claude Code i Codex. Program nie czyta danych logowania
i sam nie łączy się z internetem. Jedynie „Szukaj w internecie" otwiera przeglądarkę.

## Autor

[devkrisu](https://github.com/devkrisu)
