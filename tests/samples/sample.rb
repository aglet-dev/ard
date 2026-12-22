#!/usr/bin/env ruby
# frozen_string_literal: true

# Brennofen: plans the firings of a small pottery studio.
#
# Pieces are glazed, put on shelves and fired along a curve of ramps and
# holds.  The program checks the curves, fills the kiln and prints a plan.

require "json"
require "optparse"
require "set"
require "time"

module Brennofen
  VERSION = "1.3.0"

  # Room temperature at which every firing starts, in °C.
  AMBIENT = 20
  MAX_TEMPERATURE = 1320 # the elements do not take more

  # Orton cones and the temperature at which they bend.
  # Only the cones that the studio has in stock.
  CONES = {
    "022" => 586,
    "06" => 998,
    "04" => 1060,
    # "02" is out of stock
    "6" => 1222,
    "10" => 1285,
  }.freeze

  GLAZE_LINE = /
    \A\s*(?<name>[[:alpha:]][[:word:]\s-]*?) # name, "class" is a legal one
    \s*:\s*(?<cone>\d{1,3})              # cone { as text }
    (?:\s*\#(?<note>.*))?\z              # end of the line
  /x

  # Everything that goes wrong here can be rescued with this class.
  class Error < StandardError; end

  class CurveError < Error
    attr_reader :segment

    def initialize(message, segment: nil)
      super(message)
      @segment = segment
    end
  end

  UnknownCone = Class.new(Error)

  # Mixed into everything that is printed in the plan.
  module Printable
    def self.included(base)
      base.extend(ClassMethods)
    end

    # Methods for the class itself.
    module ClassMethods
      def label(text = nil)
        @label = text if text
        @label || name.split("::").last
      end
    end

    def to_plan(indent: 0)
      "#{" " * indent}#{self.class.label}: #{describe}"
    end

    def describe = inspect
  end

  # One leg of the curve: a ramp to a temperature and a hold.
  Segment = Struct.new(:rate, :target, :hold, keyword_init: true) do
    include Comparable

    # Hours needed, when the leg starts at +from+ degrees.
    def hours(from)
      ramp = (target - from).abs / rate.to_f
      ramp + hold / 60.0
    end

    def cooling?(from) = target < from

    def <=>(other)
      target <=> other.target
    end

    def to_s
      text = "#{rate} °C/h → #{target} °C"
      text += ", #{hold} min" if hold.positive?
      text
    end
  end

  # A named list of segments.
  #
  # Curves cannot be changed; the operators give a new curve.
  class Curve
    include Enumerable
    include Printable

    label "Brennkurve"

    DEFAULT_HOLD = 10
    LIMITS = {
      ramp: 1..400,
      hold: 0..(24 * 60),
    }.freeze

    attr_reader :name, :segments

    class << self
      # Bisque firing, slow while the water leaves the clay.
      def bisque
        new("Schrühbrand", [
          Segment.new(rate: 60, target: 120, hold: 60),
          Segment.new(rate: 100, target: 600, hold: 0),
          Segment.new(rate: 150, target: CONES.fetch("06"), hold: DEFAULT_HOLD),
        ])
      end

      def glaze(cone)
        top = CONES.fetch(cone) { raise UnknownCone, "no cone #{cone}" }
        new("Glasurbrand #{cone}", [
          Segment.new(rate: 150, target: 600, hold: 0),
          Segment.new(rate: 120, target: top - 60, hold: 0),
          Segment.new(rate: 60, target: top, hold: DEFAULT_HOLD),
        ])
      end

      private

      def checked(value, kind)
        return value if LIMITS.fetch(kind).cover?(value)

        raise CurveError, "#{kind} #{value} is not allowed"
      end
    end

    # Reads curves such as "60/120/60 100/600 150/998/10".
    def self.parse(name, text)
      segments = text.split.map do |part|
        rate, target, hold = part.split("/").map { |number| Integer(number, 10) }
        raise CurveError, "target missing in #{part.inspect}" unless target

        Segment.new(
          rate: checked(rate, :ramp),
          target: target,
          hold: checked(hold || 0, :hold),
        )
      end
      new(name, segments)
    rescue ArgumentError => e
      raise CurveError, "cannot read #{text.inspect}: #{e.message}"
    end

    def initialize(name, segments)
      @name = name
      @segments = segments.dup.freeze
      validate!
    end

    def each(&block)
      return enum_for(:each) { segments.size } unless block

      segments.each(&block)
      self
    end

    def +(other)
      Curve.new("#{name} + #{other.name}", segments + other.segments)
    end

    def [](index) = segments[index]

    # Two curves are the same when the kiln does the same;
    # the name does not matter.
    def ==(other)
      other.is_a?(Curve) && segments == other.segments
    end
    alias eql? ==

    def hash = segments.hash

    def peak
      map(&:target).max || AMBIENT
    end

    # Total time in hours.

    def hours
      from = AMBIENT
      sum do |segment|
        needed = segment.hours(from)
        from = segment.target
        needed
      end
    end

    # Temperature after +hour+ hours.
    # It is linear within a ramp and constant within a hold.
    def temperature_at(hour)
      from = AMBIENT.to_f
      left = hour.to_f
      each do |segment|
        distance = segment.target - from
        ramp = distance.abs / segment.rate
        if left < ramp
          return from + distance * (left / ramp)
        end

        left -= ramp
        hold = segment.hold / 60.0
        return segment.target.to_f if left < hold

        left -= hold
        from = segment.target.to_f
      end
      from
    end

    def describe
      format("%s, %.1f h, max. %d °C", name, hours, peak)
    end

    private

    def validate!
      raise CurveError, "a curve needs a segment" if segments.empty?

      segments.each_with_index do |segment, index|
        next if segment.target <= MAX_TEMPERATURE

        raise CurveError.new("segment #{index} is too hot", segment: segment)
      end
    end
  end

  class Glaze
    include Printable
    attr_reader :name, :cone
    attr_accessor :note # may be nil
    def initialize(name, cone, note = nil)
      @name = name
      @cone = cone
      @note = note
    end

    def self.parse(line)
      match = GLAZE_LINE.match(line) or raise Error, "not a glaze: #{line}"
      new(match[:name], match[:cone], match[:note]&.strip)
    end

    def temperature
      CONES.fetch(cone) { raise UnknownCone, "no cone #{cone}" }
    end

    def describe = "#{name} (#{cone})"
  end

  # What is to be fired.  Sizes are in centimetres.
  class Piece
    include Printable

    attr_reader :title, :width, :height
    attr_writer :glaze

    def initialize(title, width:, height:, glaze: nil)
      @title = title
      @width = width
      @height = height
      @glaze = glaze
    end

    def glaze
      @glaze || raise(Error, "#{title} has no glaze")
    end

    def raw? = @glaze.nil?

    def area = width * width

    # Sizes may be given as "12x20".
    def size=(text)
      @width, @height = text.split("x", 2).map { |part| Float(part) }
    end

    def describe
      raw? ? "#{title}, roh" : "#{title}, #{glaze.describe}"
    end
  end

  # The kiln with its shelves.
  class Kiln
    # A shelf takes pieces side by side.
    class Shelf
      attr_reader :pieces

      def initialize(area) = (@area, @pieces = area, [])

      def free
        @area - pieces.sum(&:area)
      end

      # The shelf above has to be higher than the highest piece.
      def height
        (pieces.map(&:height).max || 0) + Kiln::GAP
      end

      def <<(piece)
        raise FullError.new(piece) if piece.area > free

        pieces << piece
        self
      end

      # Raised when a piece does not fit.
      class FullError < Error
        def initialize(piece)
          super("no room for #{piece.title}")
        end
      end
    end

    GAP = 2 # centimetres of air
    attr_reader :area, :height, :shelves

    def initialize(area: 1600, height: 60)
      @area = area
      @height = height
      @shelves = []
    end

    # Puts the pieces on shelves, the highest ones first, so that pieces of
    # about the same height stand together.
    #
    # Returns the pieces that did not fit.
    def load(pieces)
      rest = []
      pieces.sort_by { |piece| [-piece.height, -piece.area] }.each do |piece|
        shelf = shelves.find { |candidate| candidate.free >= piece.area }
        if shelf.nil? && room_for?(piece)
          shelf = Shelf.new(area)
          shelves << shelf
        end

        begin
          shelf ? shelf << piece : rest << piece
        rescue Shelf::FullError
          rest << piece
        end
      end
      rest
    end

    def used_height = shelves.sum(&:height)

    def empty?
      shelves.all? { |shelf| shelf.pieces.empty? }
    end

    private def room_for?(piece)
      used_height + piece.height + GAP <= height && piece.area <= area
    end
  end

  # Decides what is fired together.
  class Planner
    Firing = Struct.new(:curve, :kiln, :starts_at) do
      def ends_at
        starts_at + (curve.hours * 3600).round
      end

      def count = kiln.shelves.sum { |shelf| shelf.pieces.size }
    end

    COOLING = 10 * 3600

    def initialize(start:, kiln_options: {})
      @start = start
      @kiln_options = kiln_options
      @log = []
    end

    # Groups the pieces by temperature and loads one kiln after the other.
    # Raw pieces come first, they need the bisque firing.
    def plan(pieces)
      raw, glazed = pieces.partition(&:raw?)
      clock = @start
      firings = []

      batches = [[Curve.bisque, raw]]
      glazed.group_by { |piece| piece.glaze.cone }.sort.each do |cone, group|
        batches << [Curve.glaze(cone), group]
      end

      batches.each do |curve, group|
        until group.empty?
          kiln = Kiln.new(**@kiln_options)
          rest = kiln.load(group)
          if rest.size == group.size
            @log << "#{rest.first.title} is too big for the kiln"
            rest = rest.drop(1)
            group = rest
            next
          end

          firing = Firing.new(curve, kiln, clock)
          firings << firing
          clock = firing.ends_at + COOLING
          group = rest
        end
      end
      firings
    end

    def warnings
      @log.dup
    end
  end

  # Writes a plan.  The formats are found by their name.
  module Report
    TEMPLATE = <<~HTML
      <!doctype html>
      <style>
      # def style; end
      td { padding: 0 }
      </style>
      <table>
      %s
      </table>
      <script>class Row { end() { return "module X"; } }</script>
    HTML

    def self.for(name)
      const_get(name.to_s.capitalize)
    rescue NameError
      raise Error, "unknown format #{name}"
    end

    class Base
      def initialize(firings) = @firings = firings

      def render = raise(NotImplementedError, "#{self.class}#render")

      protected

      attr_reader :firings

      def stamp(time) = time.strftime("%d.%m. %H:%M")
    end

    class Text < Base
      def render
        firings.each_with_index.map { |firing, index| block(firing, index + 1) }.join("\n")
      end

      private

      def block(firing, number)
        lines = ["#{number}. #{stamp(firing.starts_at)} – #{stamp(firing.ends_at)}"]
        lines << firing.curve.to_plan(indent: 3)
        firing.curve.each { |segment| lines << "     #{segment}" }
        firing.kiln.shelves.each_with_index do |shelf, level|
          lines << "   Platte #{level + 1}:"
          shelf.pieces.each { |piece| lines << piece.to_plan(indent: 5) }
        end
        lines.join("\n") + "\n"
      end
    end

    class Json < Base
      def render
        JSON.pretty_generate(firings.map { |firing| row(firing) })
      end

      private

      # Keys are English, they are read by other programs.
      def row(firing)
        {
          curve: firing.curve.name,
          start: firing.starts_at.iso8601,
          end: firing.ends_at.iso8601,
          pieces: firing.count,
        }
      end
    end

    class Html < Base
      def render
        rows = firings.map do |firing|
          "<tr><td>#{stamp(firing.starts_at)}</td><td>#{firing.curve.describe}</td></tr>"
        end
        TEMPLATE % rows.join("\n")
      end
    end
  end
end

# The curve of the studio for crystal glazes is an extension, so it
# is added from outside.
class Brennofen::Curve
  CRYSTAL = parse("Kristallbrand", "120/600 180/1260/10 300/1080/180")

  # Is there a leg that goes down?
  def cooling?
    from = Brennofen::AMBIENT
    any? do |segment|
      down = segment.cooling?(from)
      from = segment.target
      down
    end
  end
end

# Reads the pieces from a text:
#
#   Schale 12x8 Celadon:6
#   Krug 14x30
def read_pieces(text)
  text.each_line.filter_map do |line|
    line = line.strip
    next if line.empty? || line.start_with?("#")

    title, size, glaze = line.split(/\s+/, 3)
    piece = Brennofen::Piece.new(title, width: 0, height: 0)
    piece.size = size
    piece.glaze = Brennofen::Glaze.parse(glaze) if glaze
    piece
  end
end

DEMO = <<~TEXT
  # def of the demo data
  Schale 12x8 Celadon:6
  Krug 14x30
  Teller 26x4 Shino:10 # end of the series
  Vase 18x42 Tenmoku:10
  Becher 8x10
  Übertopf 30x28 Weiß matt:6
TEXT

def usage_error(message)
  warn "brennofen: #{message}"
  exit 2
end

# This comment belongs to nothing.

def main(argv)
  options = { format: "text", start: Time.now, height: 60 }
  parser = OptionParser.new do |opts|
    opts.banner = "usage: brennofen [options] [file]"
    opts.on("-f", "--format NAME", %w[text json html]) { |value| options[:format] = value }
    opts.on("-s", "--start TIME") { |value| options[:start] = Time.parse(value) }
    opts.on("--height CM", Integer) { |value| options[:height] = value }
    opts.on("--crystal") do
      puts Brennofen::Curve::CRYSTAL.to_plan
      exit
    end
    opts.on("--version") do
      puts Brennofen::VERSION
      exit
    end
  end
  parser.parse!(argv)

  text = argv.empty? ? DEMO : File.read(argv.first, encoding: "UTF-8")
  planner = Brennofen::Planner.new(
    start: options[:start],
    kiln_options: { height: options[:height] },
  )
  firings = planner.plan(read_pieces(text))
  puts Brennofen::Report.for(options[:format]).new(firings).render
  planner.warnings.each { |warning| warn "brennofen: #{warning}" }
rescue OptionParser::ParseError, Brennofen::Error => e
  usage_error(e.message)
end

main(ARGV) if $PROGRAM_NAME == __FILE__

__END__
class NotCode
  def nothing
  end
end
