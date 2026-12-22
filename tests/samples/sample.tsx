import { createContext, memo, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { ChangeEvent, FC, ReactNode } from "react";

/** One recipe card as the kitchen server sends it. */
export interface Recipe {
  id: number;
  title: string;
  minutes: number;
  tags: string[];
}

type Theme = "light" | "dark";

/** Props shared by all boxes. */
interface BoxProps {
  title?: string;
  children?: ReactNode;
  onClose?: () => void;
}

// The default is only used in tests.
const ThemeContext = createContext<Theme>("light");

export const MAX_MINUTES = 180; // three hours, {slow food}
export function useTheme(): Theme {
  return useContext(ThemeContext);
}

/**
 * Value that follows its source with a delay.
 */
export function useDebounced<T>(value: T, delay = 200): T {
  const [settled, setSettled] = useState(value);

  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), delay);
    return () => clearTimeout(timer);
  }, [value, delay]);

  return settled;
}

export const Box: FC<BoxProps> = ({ title = "Ohne Titel", children, onClose }) => {
  const theme = useTheme();
  return (
    <section className={`box box-${theme}`}>
      <header>
        <h2>{title}</h2>
        {onClose && <button onClick={onClose}>×</button>}
      </header>
      {/* function NotASymbol() { return null; } */}
      {children}
    </section>
  );
};

interface ListProps<T> {
  items: readonly T[];
  empty?: ReactNode;
  keyOf(item: T): string | number;
  render(item: T, index: number): ReactNode;
}

/** Generic list, the arrow needs a comma after the type parameter. */
export const List = <T,>({ items, empty = null, keyOf, render }: ListProps<T>) => {
  if (items.length === 0) {
    return <p className="empty">{empty}</p>;
  }
  return (
    <ul>
      {items.map((item, index) => (
        <li key={keyOf(item)}>{render(item, index)}</li>
      ))}
    </ul>
  );
};

const Badge = ({ text }: { text: string }) => <span className="badge">#{text}</span>;

const labels = {
  heading: "Rezepte für heute",
  minutes: (count: number) => `${count} min`,

  /** Plural is the same word in the interface. */
  found(count: number): string {
    return count === 1 ? "one recipe" : `${count} recipes`;
  },
};

/** Row of the list, rendered again only when its recipe changes. */
export const RecipeRow = memo(({ recipe, onPick }: {
  recipe: Recipe;
  onPick: (id: number) => void;
}) => {
  const pick = () => onPick(recipe.id);

  return (
    <article onClick={pick}>
      <strong>{recipe.title}</strong> <em>{labels.minutes(recipe.minutes)}</em>
      {recipe.tags.map((tag) => <Badge key={tag} text={tag} />)}
    </article>
  );
});

export namespace Filters {
  export type Predicate = (recipe: Recipe) => boolean;

  export const quick: Predicate = (recipe) => recipe.minutes <= 30;

  /** Matches title and tags, ignoring case. */
  export function text(query: string): Predicate {
    const needle = query.trim().toLowerCase();
    return ({ title, tags }) =>
      title.toLowerCase().includes(needle) || tags.some((tag) => tag.includes(needle));
  }
}

enum Mode { All = "all", Quick = "quick" }

interface BrowserProps {
  recipes: Recipe[];
  initialMode?: Mode;
}

/**
 * Search field, mode switch and result list.
 */

export function RecipeBrowser({
  recipes,
  initialMode = Mode.All,
}: BrowserProps) {
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState<Mode>(initialMode);
  const [picked, setPicked] = useState<number | null>(null);
  const settledQuery = useDebounced(query);

  const visible = useMemo(() => {
    const matches = Filters.text(settledQuery);
    return recipes.filter((recipe) => {
      return matches(recipe) && (mode === Mode.All || Filters.quick(recipe));
    });
  }, [recipes, settledQuery, mode]);

  const pick = useCallback((id: number) => setPicked(id), []);

  const onQuery = (event: ChangeEvent<HTMLInputElement>): void => {
    setQuery(event.target.value);
  };

  /** Flips between the two modes. */
  function toggleMode() {
    setMode((current) => (current === Mode.All ? Mode.Quick : Mode.All));
  }

  return (
    <Box title={labels.heading} onClose={() => setPicked(null)}>
      <input value={query} onChange={onQuery} placeholder="z. B. Käse {alt}" />
      <button onClick={toggleMode}>{mode}</button>
      <p>{labels.found(visible.length)}</p>
      <List<Recipe>
        items={visible}
        empty={<>nothing here</>}
        keyOf={(recipe) => recipe.id}
        render={(recipe) => <RecipeRow recipe={recipe} onPick={pick} />}
      />
      {picked !== null && <footer>picked: {picked}</footer>}
    </Box>
  );
}

export default class {
  static readonly VERSION = "1.4";

  constructor(private readonly theme: Theme) {}

  // Kept tiny on purpose.
  render(recipes: Recipe[]) {
    return (
      <ThemeContext.Provider value={this.theme}>
        <RecipeBrowser recipes={recipes} />
      </ThemeContext.Provider>
    );
  }
}
