// Tide tables for a small harbour, in a file-scoped namespace.
using System;
using System.Collections.Generic;
using System.Linq;

namespace Harbour.Tides;

/// <summary>High or low water.</summary>
public enum TideKind { High, Low }

/// <summary>One turn of the tide.</summary>
public record Turn(TimeOnly Time, double Metres, TideKind Kind)
{
    public bool IsSpring => Kind == TideKind.High && Metres > 4.5;

    public override string ToString() => $"{Time:HH:mm} {Metres:0.0} m";
}

public delegate double Correction(double metres);

// Not a doc comment.
public interface ITable<out T> where T : Turn
{
    string Port { get; }

    /// <summary>All turns of a day.</summary>
    IReadOnlyList<T> On(DateOnly day);
}

/// <summary>
/// A table that is calculated: every tide is 6 h 12 min after the last.
/// </summary>
[Serializable]
public sealed class SimpleTable : ITable<Turn>
{
    /// <summary>Time between two turns.</summary>
    public static readonly TimeSpan Step = new TimeSpan(6, 12, 0);

    private const double Mean = 2.5;

    private readonly double _range;
    private readonly Correction _correct;

    public SimpleTable(string port, double range) : this(port, range, m => m) { }

    public SimpleTable(string port, double range, Correction correct)
    {
        Port = port;
        _range = range;
        _correct = correct;
    }

    public string Port { get; }

    public Turn this[DateOnly day, int index] => On(day)[index];

    public IReadOnlyList<Turn> On(DateOnly day)
    {
        var start = new TimeOnly(day.DayNumber % 6, 0);

        // Even turns are high.
        Turn Make(int index)
        {
            var kind = index % 2 == 0 ? TideKind.High : TideKind.Low;
            double metres = Mean + (kind == TideKind.High ? _range : -_range) / 2;
            return new Turn(start.Add(Step * index), _correct(metres), kind);
        }

        return Enumerable.Range(0, 3).Select(Make).ToList();
    }

    /// <summary>Where a boat may lie – depth in metres.</summary>
    public static class Berths
    {
        public const double Quay = 3.2;

        [Obsolete("Moved to the ferry pier; see \"Berths { }\"")]
        public static bool Fits(double draught) { return draught < Quay; }
    }
}
