"use client"

import { Sun, Moon, SunMoon } from "lucide-react";
import { useCardDarkStyle, useCardFade, useTheme, type CardDarkStyle } from "../lib/theme-provider";
import { Button } from "./ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuTrigger,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuCheckboxItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
} from "./ui/dropdown-menu";

const OPTIONS = [
  { value: "light", label: "Light", Icon: Sun },
  { value: "dark", label: "Dark", Icon: Moon },
  { value: "system", label: "Automatic", Icon: SunMoon },
] as const;

// How dark-mode cards are rendered. Kept separate from the app chrome theme
// (above), matching Anki/AnkiDroid where card night styling is its own choice.
const CARD_STYLE_OPTIONS = [
  { value: "anjuman", label: "Anjuman" },
  { value: "anki", label: "Anki" },
  { value: "ankidroid", label: "AnkiDroid" },
  { value: "ankidroid-dark", label: "AnkiDroid dark" },
] as const;

export function ThemeSelector() {
  const { theme, setTheme } = useTheme();
  const { cardDarkStyle, setCardDarkStyle } = useCardDarkStyle();
  const { cardFade, setCardFade } = useCardFade();

  const ValueIcon = OPTIONS.find((o) => o.value === theme)?.Icon ?? Sun;

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button variant="ghost" size="icon-sm" aria-label="Theme">
            <ValueIcon />
          </Button>
        }
      />
      <DropdownMenuContent align="start" className="w-48">
        <DropdownMenuGroup>
          <DropdownMenuLabel>Theme</DropdownMenuLabel>
        </DropdownMenuGroup>
        <DropdownMenuRadioGroup
          value={theme}
          onValueChange={(v) => setTheme(v as "light" | "dark" | "system")}
        >
          {OPTIONS.map(({ value, label, Icon }) => (
            <DropdownMenuRadioItem key={value} value={value}>
              <Icon />
              {label}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuLabel>Dark card style</DropdownMenuLabel>
        </DropdownMenuGroup>
        <DropdownMenuRadioGroup
          value={cardDarkStyle}
          onValueChange={(v) => setCardDarkStyle(v as CardDarkStyle)}
        >
          {CARD_STYLE_OPTIONS.map(({ value, label }) => (
            <DropdownMenuRadioItem key={value} value={value}>
              {label}
            </DropdownMenuRadioItem>
          ))}
        </DropdownMenuRadioGroup>
        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          <DropdownMenuCheckboxItem
            checked={cardFade}
            onCheckedChange={(checked) => setCardFade(checked)}
          >
            Fade in new card
          </DropdownMenuCheckboxItem>
        </DropdownMenuGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
