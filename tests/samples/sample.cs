// Planning for a small letterpress workshop: paper stock, jobs, presses.
// This comment is the head of the file and belongs to nobody.
#nullable enable

using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Text;
using static System.Math;

namespace Letterpress.Stock
{
    /// <summary>Marks types that are written to the ledger.</summary>
    [AttributeUsage(
        AttributeTargets.Class | AttributeTargets.Struct,
        AllowMultiple = false,
        Inherited = false)]
    public sealed class LedgerAttribute : Attribute
    {
        public LedgerAttribute(string page) => Page = page;

        /// <summary>The page, e.g. "A { 4 }".</summary>
        public string Page { get; }
    }

    /// <summary>How the fibres run.</summary>
    public enum Grain { Long, Short }

    // Flags, because a sheet can have several finishes at once.
    [Flags]
    public enum Finish
    {
        None = 0,
        /// <summary>Not listed: a member.</summary>
        Laid = 1,
        Deckle = 2,
        Cotton = 4,
    }

    /// <summary>
    /// A length in micrometres, so that sums are exact.
    /// </summary>
    public readonly struct Length : IComparable<Length>, IEquatable<Length>
    {
        private const int PerMillimetre = 1000;

        /// <summary>No length at all.</summary>
        public static readonly Length Zero = new Length(0);

        private readonly long _value; /// this stands behind code
        private Length(long value)
        {
            _value = value;
        }

        public double Millimetres => _value / (double)PerMillimetre;

        public static Length FromMillimetres(double millimetres)
        {
            return new Length((long)Round(millimetres * PerMillimetre));
        }

        public static Length operator +(Length a, Length b) => new Length(a._value + b._value);

        public static Length operator -(Length a, Length b) => new Length(a._value - b._value);

        /// <summary>Scales a length.</summary>
        public static Length operator *(Length a, int factor)
        {
            return new Length(checked(a._value * factor));
        }

        public static bool operator ==(Length a, Length b) => a.Equals(b);
        public static bool operator !=(Length a, Length b) => !a.Equals(b);
        public static bool operator <(Length a, Length b) => a._value < b._value;
        public static bool operator >(Length a, Length b) => a._value > b._value;

        /// <summary>Writes "210.5 mm".</summary>
        public static explicit operator string(Length length)
        {
            return length.ToString();
        }

        public static implicit operator double(Length length) => length.Millimetres;

        public int CompareTo(Length other) => _value.CompareTo(other._value);

        public bool Equals(Length other) => _value == other._value;

        public override bool Equals(object? obj) => obj is Length other && Equals(other);

        public override int GetHashCode() => _value.GetHashCode();

        /* An ordinary block comment. */
        public override string ToString()
        {
            return Millimetres.ToString("0.###", CultureInfo.InvariantCulture) + " mm";
        }
    }

    /// <summary>A kind of paper.</summary>
    /// <param name="Name">The name on the shelf.</param>
    /// <param name="Grams">Weight in g/m².</param>
    [Ledger("paper")]
    public record Paper(
        string Name,
        int Grams,
        Length Width,
        Length Height)
    {
        /** <summary>The sheet that everybody uses.</summary> */
        public static readonly Paper Standard = new Paper(
            "Büttenpapier",
            300,
            Length.FromMillimetres(500),
            Length.FromMillimetres(700));

        public Finish Finish { get; init; } = Finish.None;

        public Grain Grain
        {
            get
            {
                return Height > Width ? Grain.Long : Grain.Short;
            }
        }

        public Paper(string name, int grams)
            : this(name, grams, Standard.Width, Standard.Height)
        {
        }

        /// <summary>How many pieces fit on one sheet.</summary>
        public int Yield(Length width, Length height)
        {
            /// <summary>One direction only.</summary>
            static int Fit(Length sheet, Length piece)
            {
                return (int)Floor(sheet.Millimetres / piece.Millimetres);
            }

            int upright = Fit(Width, width) * Fit(Height, height);
            int turned = Fit(Width, height) * Fit(Height, width);
            return Max(upright, turned);
        }
    }

    public sealed record Envelope(string Name, int Grams) : Paper(Name, Grams);

    /// <summary>Is told when a shelf runs low.</summary>

    public delegate void LowStockHandler(object sender, Paper paper, int left);

    /// <summary>Picks one of two things.</summary>
    public delegate TResult Choice<in TFirst, in TSecond, out TResult>(
        TFirst first,
        TSecond second)
        where TFirst : notnull
        where TSecond : notnull;

    /// <summary>Everything on the shelves.</summary>
    [Ledger("shelf")]
    public class Shelf
    {
        public const int LowMark = 25;

        private readonly Dictionary<Paper, int> _sheets = new();
        private LowStockHandler? _lowStock;

        /// <summary>Raised after a withdrawal.</summary>
        public event LowStockHandler LowStock
        {
            add { _lowStock += value; }
            remove { _lowStock -= value; }
        }

        public event EventHandler? Emptied;

        /// <summary>Sheets of one paper; 0 when unknown.</summary>
        public int this[Paper paper]
        {
            get => _sheets.TryGetValue(paper, out int count) ? count : 0;
            private set => _sheets[paper] = value;
        }

        public Paper? this[string name] => _sheets.Keys.FirstOrDefault(p => p.Name == name);

        public int Total
        {
            get { return _sheets.Values.Sum(); }
        }

        public void Add(Paper paper, int count)
        {
            if (count <= 0)
            {
                throw new ArgumentOutOfRangeException(nameof(count), $"{{count}} is {count}");
            }
            this[paper] += count;
        }

        public void Add(Paper paper) => Add(paper, 1);

        public bool TryTake(
            Paper paper,
            int count,
            out int missing)
        {
            int left = this[paper] - count;
            missing = Max(0, -left);
            if (left < 0)
            {
                return false;
            }
            this[paper] = left;
            if (left < LowMark)
            {
                _lowStock?.Invoke(this, paper, left);
            }
            if (Total == 0)
            {
                Emptied?.Invoke(this, EventArgs.Empty);
            }
            return true;
        }

        public IEnumerator<KeyValuePair<Paper, int>> GetEnumerator()
        {
            foreach (var pair in _sheets.OrderBy(p => p.Key.Name, StringComparer.Ordinal))
            {
                yield return pair;
            }
        }
    }
}

namespace Letterpress
{
    using Letterpress.Stock;

    /// <summary>Things that have a price.</summary>
    public interface IPriced
    {
        /// <summary>Cents per started hour.</summary>
        const int HourlyRate = 6400;

        string Title { get; }

        event EventHandler? PriceChanged;

        int this[int quantity] { get; }

        /// <summary>The price in cents.</summary>
        int Price();

        int Price(int discountPercent) => Price() * (100 - discountPercent) / 100;
    }

    namespace Jobs
    {
        /// <summary>The way a job goes.</summary>
        public enum Stage
        {
            Draft,
            Proof,
            Printing,
            Done
        }

        public class StageException : InvalidOperationException
        {
            public Stage From { get; }
            public Stage To { get; }

            public StageException(Stage from, Stage to)
                : base($"cannot go from {from} to {to}")
            {
                From = from;
                To = to;
            }
        }

        /// <summary>
        /// Base of all jobs.
        /// </summary>
        /// <typeparam name="TOptions">Options of the kind of job.</typeparam>
        public abstract class Job<TOptions> : IPriced
            where TOptions : class, new()
        {
            private static int s_lastNumber;

            /// <summary>Allowed steps.</summary>
            // A dictionary would be too much for four entries.
            protected static readonly (Stage From, Stage To)[] Steps =
            {
                (Stage.Draft, Stage.Proof),
                (Stage.Proof, Stage.Draft),
                (Stage.Proof, Stage.Printing),
                (Stage.Printing, Stage.Done),
            };

            static Job()
            {
                s_lastNumber = 100;
            }

            protected Job(string title, int copies)
            {
                Title = title;
                Copies = copies;
                Number = ++s_lastNumber;
            }

            public string Title { get; }

            public int Copies { get; private set; }

            public int Number { get; }

            public Stage Stage { get; private set; } = Stage.Draft;

            public TOptions Options { get; } = new TOptions();

            /// <summary>Colours, or 0 for blind embossing.</summary>
            public abstract int Colours { get; }

            public event EventHandler? PriceChanged;

            public int this[int quantity]
            {
                get
                {
                    int old = Copies;
                    Copies = quantity;
                    try
                    {
                        return Price();
                    }
                    finally
                    {
                        Copies = old;
                    }
                }
            }

            /// <summary>Hours at the press.</summary>
            protected abstract double Hours();

            public virtual int Price()
            {
                int hours = (int)Ceiling(Hours());
                return hours * IPriced.HourlyRate + Copies * 12;
            }

            public void Resize(int copies)
            {
                Copies = copies;
                PriceChanged?.Invoke(this, EventArgs.Empty);
            }

            public void MoveTo(Stage next)
            {
                if (!Steps.Contains((Stage, next)))
                {
                    throw new StageException(Stage, next);
                }
                Stage = next;
            }

            /// <summary>Goes through several stages.</summary>
            public void MoveTo(Stage first, params Stage[] more)
            {
                MoveTo(first);
                Array.ForEach(more, stage => MoveTo(stage));
            }

            /** A line for the list: number, title, price. */
            public override string ToString()
            {
                string price = (Price() / 100m).ToString("0.00", CultureInfo.InvariantCulture);
                return $"#{Number} {Title} ({(Colours == 0 ? "blind" : Colours + " col.")}): {price} €";
            }
        }

        #region Concrete jobs

        /// <summary>Options for cards.</summary>
        public class CardOptions
        {
            public bool RoundCorners { get; set; }
            public bool GiltEdge { get; set; }
        }

        [Ledger("cards")]
        public sealed class CardJob : Job<CardOptions>
        {
            public CardJob(string title, int copies, int colours) : base(title, copies)
            {
                Colours = colours;
            }

            public CardJob(string title) : this(title, 100, 1) { }

            public override int Colours { get; }

            protected override double Hours()
            {
                double setup = 0.75 * Max(1, Colours);
                double run = Copies / 600.0 * Max(1, Colours);
                if (Options.RoundCorners)
                {
                    run += Copies / 2000.0;
                }
                return setup + (Options.GiltEdge ? run * 2 : run);
            }
        }

        /// <summary>A poster made of wood type.</summary>
        public class PosterJob : Job<PosterJob.Settings>
        {
            /// <summary>Nested, since nobody else needs it.</summary>
            public class Settings
            {
                public Length Margin { get; set; } = Length.FromMillimetres(20);

                /// <summary>Wood type sizes in lines.</summary>
                public class Sizes
                {
                    public static readonly int[] All = { 6, 8, 10, 12, 20 };

                    public static int Nearest(int lines)
                    {
                        return All.OrderBy(size => Abs(size - lines)).First();
                    }
                }
            }

            private readonly List<string> _lines = new();

            public PosterJob(string title, int copies) : base(title, copies) { }

            public override int Colours => 2;

            public PosterJob Line(string text)
            {
                _lines.Add(text);
                return this;
            }

            public PosterJob Line(string text, int times)
            {
                for (int i = 0; i < times; i++) { Line(text); }
                return this;
            }

            protected override double Hours() => 1.5 + _lines.Count * 0.25 + Copies / 150.0;
        }

        #endregion
    }
}

namespace Letterpress.Presses
{
    using Letterpress.Jobs;
    using Letterpress.Stock;

    /// <summary>A queue that serves small keys first.</summary>
    /// <typeparam name="TKey">What is compared.</typeparam>
    /// <typeparam name="TItem">What is stored.</typeparam>
    internal sealed class Lane<TKey, TItem>
        where TKey : IComparable<TKey>
        where TItem : class
    {
        private struct Entry
        {
            public TKey Key;
            public TItem Item;

            public Entry(TKey key, TItem item)
            {
                Key = key;
                Item = item;
            }
        }

        private readonly List<Entry> _entries = new();

        public int Count => _entries.Count;

        public void Enqueue(TKey key, TItem item)
        {
            int at = _entries.FindIndex(entry => entry.Key.CompareTo(key) > 0);
            _entries.Insert(at < 0 ? _entries.Count : at, new Entry(key, item));
        }

        [MethodImpl(MethodImplOptions.AggressiveInlining)]
        public TItem? Dequeue()
        {
            if (_entries.Count == 0)
            {
                return null;
            }
            TItem item = _entries[0].Item;
            _entries.RemoveAt(0);
            return item;
        }
    }

    /// <summary>One machine with its lane.</summary>
    public class Press : IDisposable
    {
        private readonly Lane<int, IPriced> _lane = new();
        private readonly StringBuilder _log = new();
        private bool _disposed;

        public Press(string name)
        {
            Name = name;
        }

        ~Press()
        {
            Dispose(false);
        }

        public string Name { get; }

        /// <summary>What happened so far.</summary>
        public string Log
        {
            get
            {
                string Title() => $"== {Name} ==";

                return Title() + Environment.NewLine + _log;
            }
        }

        public void Queue(IPriced job)
        {
            _lane.Enqueue(-job.Price(), job);
        }

        /// <summary>
        /// Prints everything; dear jobs come first.
        /// </summary>
        [Obsolete(
            "Use a planner { with a shelf } instead",
            error: false)]
        public int Run(
            Shelf shelf,
            Paper paper)
        {
            int printed = 0;

            /* Only used by the loop below. */
            bool Print<T>(T job, Func<T, int> sheets) where T : IPriced
            {
                void Note(string text)
                {
                    _log.Append("  ").AppendLine(text);
                }

                int needed = sheets(job);
                if (!shelf.TryTake(paper, needed, out int missing))
                {
                    Note($"{job.Title}: {missing} sheets missing");
                    return false;
                }
                Note($"{job.Title}: ok");
                return true;
            }

            while (_lane.Dequeue() is { } next)
            {
                if (Print(next, job => 1 + job.Price() / 5000))
                {
                    printed++;
                }
            }

            Action<int> finish = delegate (int count)
            {
                _log.AppendLine("printed: " + count);
            };
            finish(printed);
            return printed;
        }

        public void Dispose()
        {
            Dispose(true);
            GC.SuppressFinalize(this);
        }

        protected virtual void Dispose(bool disposing)
        {
            if (_disposed) return;
            if (disposing) _log.Clear();
            _disposed = true;
        }
    }

    internal static partial class Program
    {
        private const string Help = @"usage: press [name]
    ""name"" is the machine; class Fake { void Method() { } }
";

        private static readonly string Banner = """
            namespace Fake {
                "Letterpress" – seit 1923 }
            """;

        private static void Main(string[] args)
        {
            Console.WriteLine(args.Length > 1 ? Help : Banner);
            var shelf = new Shelf();
            shelf.LowStock += (_, paper, left) => Console.WriteLine($"low: {paper.Name} ({left})");
            shelf.Add(Paper.Standard, 60);

            using var press = new Press(args.FirstOrDefault() ?? "Tiegel");
            foreach (IPriced job in SampleJobs())
            {
                Console.WriteLine(job);
                press.Queue(job);
            }
#pragma warning disable CS0618
            press.Run(shelf, Paper.Standard);
#pragma warning restore CS0618
            Console.Write(press.Log);
        }
    }

    // The other half of the program.
    internal static partial class Program
    {
        private static IEnumerable<IPriced> SampleJobs()
        {
            yield return new CardJob("Visitenkarte");
            yield return new CardJob("Menu “été”", 40, 2);
            yield return new PosterJob("Jahrmarkt", 80).Line("HEUTE").Line("★", 3);
        }
    }
}
