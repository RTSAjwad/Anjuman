import { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";

// Three way theme: light, dark, or follow the OS `prefers-color-scheme`.
// The resolved value is applied as the `.dark` class on <html>; "system" resolves
// against `matchMedia` and re-resolves on change.

type Theme = "light" | "dark" | "system";

export type CardDarkStyle = "anjuman" | "anki" | "ankidroid" | "ankidroid-dark";

interface ThemeContextValue {
  theme: Theme;
  resolvedTheme: "light" | "dark";
  setTheme: (theme: Theme) => void;
  /** Card palette used while the resolved theme is dark. */
  cardDarkStyle: CardDarkStyle;
  setCardDarkStyle: (style: CardDarkStyle) => void;
  /** Cross-fade the study card in when a new frame becomes visible. */
  cardFade: boolean;
  setCardFade: (enabled: boolean) => void;
}

const STORAGE_KEY = "anjuman-theme";
const CARD_STYLE_KEY = "anjuman-card-dark-style";
const CARD_FADE_KEY = "anjuman-card-fade";

const ThemeContext = createContext<ThemeContextValue | null>(null);

// Resolve "system" against the current media query (used by the inline script and
// the provider without touching window during SSR).
function systemPrefersDark(): boolean {
  return (
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
  );
}

function readStoredTheme(): Theme {
  if (typeof window === "undefined") return "system";
  const stored = window.localStorage.getItem(STORAGE_KEY);
  if (stored === "light" || stored === "dark" || stored === "system") return stored;
  return "system";
}

function readStoredCardStyle(): CardDarkStyle {
  if (typeof window === "undefined") return "anki";
  const stored = window.localStorage.getItem(CARD_STYLE_KEY);
  if (stored === "anjuman" || stored === "ankidroid" || stored === "ankidroid-dark") {
    return stored;
  }
  return "anki";
}

function readStoredCardFade(): boolean {
  if (typeof window === "undefined") return false;
  return window.localStorage.getItem(CARD_FADE_KEY) === "true";
}

function applyThemeClass(resolved: "light" | "dark") {
  const root = document.documentElement;
  root.classList.toggle("dark", resolved === "dark");
  root.style.colorScheme = resolved;
}

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [theme, setThemeState] = useState<Theme>(readStoredTheme);
  const [resolvedTheme, setResolvedTheme] = useState<"light" | "dark">(() =>
    theme === "system" ? (systemPrefersDark() ? "dark" : "light") : theme,
  );
  const [cardDarkStyle, setCardDarkStyleState] = useState<CardDarkStyle>(readStoredCardStyle);
  const [cardFade, setCardFadeState] = useState<boolean>(readStoredCardFade);

  const setTheme = useCallback((next: Theme) => {
    setThemeState(next);
    if (typeof window !== "undefined") {
      window.localStorage.setItem(STORAGE_KEY, next);
    }
  }, []);

  const setCardDarkStyle = useCallback((next: CardDarkStyle) => {
    setCardDarkStyleState(next);
    if (typeof window !== "undefined") {
      window.localStorage.setItem(CARD_STYLE_KEY, next);
    }
  }, []);

  const setCardFade = useCallback((next: boolean) => {
    setCardFadeState(next);
    if (typeof window !== "undefined") {
      window.localStorage.setItem(CARD_FADE_KEY, next ? "true" : "false");
    }
  }, []);

  // Apply the `.dark` class whenever the resolved theme changes.
  useEffect(() => {
    applyThemeClass(resolvedTheme);
  }, [resolvedTheme]);

  // Re-resolve "system" whenever the OS preference changes.
  useEffect(() => {
    if (typeof window === "undefined") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = () => {
      if (theme === "system") {
        setResolvedTheme(mq.matches ? "dark" : "light");
      }
    };
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, [theme]);

  // Track the theme → resolved mapping (handles switching into/out of "system").
  useEffect(() => {
    setResolvedTheme(theme === "system" ? (systemPrefersDark() ? "dark" : "light") : theme);
  }, [theme]);

  const value = useMemo(
    () => ({ theme, resolvedTheme, setTheme, cardDarkStyle, setCardDarkStyle, cardFade, setCardFade }),
    [theme, resolvedTheme, setTheme, cardDarkStyle, setCardDarkStyle, cardFade, setCardFade],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

// eslint-disable-next-line react-refresh/only-export-components
export function useTheme(): ThemeContextValue {
  const ctx = useContext(ThemeContext);
  if (ctx === null) {
    throw new Error("useTheme must be used within a ThemeProvider");
  }
  return ctx;
}

// eslint-disable-next-line react-refresh/only-export-components
export function useCardDarkStyle(): Pick<ThemeContextValue, "cardDarkStyle" | "setCardDarkStyle"> {
  const { cardDarkStyle, setCardDarkStyle } = useTheme();
  return { cardDarkStyle, setCardDarkStyle };
}

// eslint-disable-next-line react-refresh/only-export-components
export function useCardFade(): Pick<ThemeContextValue, "cardFade" | "setCardFade"> {
  const { cardFade, setCardFade } = useTheme();
  return { cardFade, setCardFade };
}
