// Package main runs a small parcel sorting simulation.
//
// Parcels arrive at a hall, are routed to chutes and leave in batches.
package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"sort"
	"strings"
	"sync"
	"time"
)

// MaxWeight is the heaviest parcel in grams.
const MaxWeight = 31_500

const defaultHall = "north" // used when no flag is given

// Limits of the belt.
// Both are measured in parcels.
const beltMin, beltMax = 1, 64

// Class says how urgent a parcel is.
type Class int

// The classes in rising order.
const (
	// Economy parcels may wait.
	Economy Class = iota
	Standard
	Express // same day
	_
	// Medical parcels go first.
	//
	// They are never batched.
	Medical
)

const (
	kilo = 1000 // grams

	/* tonne is used for
	   the totals only. */
	tonne = 1000 * kilo

	// This remark is detached.

	unitSmall, unitLarge = "g", "kg"
)

// Errors that callers can test for.
var (
	ErrTooHeavy = errors.New("parcel is too heavy")
	// ErrNoRoute is returned for unknown towns.
	ErrNoRoute = errors.New("no route")

	errClosed = fmt.Errorf(
		"hall %q is closed {",
		defaultHall,
	)
)

var classNames = map[Class]string{
	Economy:  "economy",
	Standard: "standard",
	Express:  "express",
	Medical:  "médical ✚",
}

/*
banner is printed at the start.

It contains braces on purpose.
*/
var banner = `
  == sorting hall ==
  func notReal() {
  // not a comment
`

var started, finished time.Time

var _ Router = (*TableRouter)(nil)

// Not attached: a blank line follows.

var config = struct {
	Hall    string
	Workers int
}{
	Hall:    defaultHall,
	Workers: 2,
}

// Weight is given in grams.
type Weight uint32

// String formats the weight with a unit.
func (w Weight) String() string {
	if w >= kilo {
		return fmt.Sprintf("%.1f %s", float64(w)/kilo, unitLarge)
	}
	return fmt.Sprintf("%d %s", uint32(w), unitSmall)
}

func (c Class) String() string { return classNames[c] }

type (
	// Parcel is one item on the belt.
	Parcel struct {
		ID     int
		Town   string
		Weight Weight
		Class  Class
		// Size is optional.
		Size *struct {
			Width, Height int
		}
	}

	// Filter decides whether a parcel stays on the belt.
	Filter func(p *Parcel) bool

	chuteID = int

	// Router finds the chute for a parcel.
	Router interface {
		fmt.Stringer

		// Route gives the chute or ErrNoRoute.
		Route(p *Parcel) (chute chuteID, err error)
		Towns() []string // sorted
		// Learn adds a town.
		// Known towns are overwritten.
		Learn(
			town string,
			chute chuteID,
		)
	}
)

// Number is the constraint of the counters.
type Number interface {
	~int | ~uint32 | ~float64
}

// Pair keeps two values together.
type Pair[K comparable, V any] struct {
	Key   K
	Value V
}

type empty struct{}

type Closer interface{ Close() error }

// Sum adds up all values.
func Sum[T Number](values ...T) T {
	var total T
	for _, v := range values {
		total += v
	}
	return total
}

// Counter counts keys.
type Counter[K comparable, N Number] struct {
	mu     sync.Mutex
	counts map[K]N
}

// NewCounter creates an empty counter.
func NewCounter[K comparable, N Number]() *Counter[K, N] {
	return &Counter[K, N]{counts: make(map[K]N)}
}

// Add raises the count of a key.
func (c *Counter[K, N]) Add(key K, n N) {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.counts[key] += n
}

// Top gives the largest entries, biggest first.
//
// Entries with the same count come in no particular order.
func (c *Counter[K, N]) Top(limit int) []Pair[K, N] {
	c.mu.Lock()
	defer c.mu.Unlock()

	pairs := make([]Pair[K, N], 0, len(c.counts))
	for k, n := range c.counts {
		pairs = append(pairs, Pair[K, N]{Key: k, Value: n})
	}
	sort.Slice(pairs, func(i, j int) bool {
		return pairs[i].Value > pairs[j].Value
	})
	if limit < len(pairs) {
		pairs = pairs[:limit]
	}
	return pairs
}

func (*Counter[_, _]) Close() error { return nil } // nothing to do
// TableRouter looks towns up in a table.
type TableRouter struct {
	table map[string]chuteID
	last  chuteID
}

// NewTableRouter reads lines like `town=3`.
func NewTableRouter(r io.Reader) (*TableRouter, error) {
	// entry is one parsed line.
	type entry struct {
		town  string
		chute chuteID
	}

	raw, err := io.ReadAll(r)
	if err != nil {
		return nil, fmt.Errorf("read routes: %w", err)
	}

	parse := func(line string) (entry, error) {
		var e entry
		town, number, ok := strings.Cut(line, "=")
		if !ok {
			return e, fmt.Errorf("line %q has no '='", line)
		}
		if _, err := fmt.Sscanf(number, "%d", &e.chute); err != nil {
			return e, fmt.Errorf("line %q: %w", line, err)
		}
		e.town = strings.TrimSpace(town)
		return e, nil
	}

	t := &TableRouter{table: map[string]chuteID{}}
	for _, line := range strings.Split(string(raw), "\n") {
		line = strings.TrimSpace(line)
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		e, err := parse(line)
		if err != nil {
			return nil, err
		}
		t.Learn(e.town, e.chute)
	}
	return t, nil
}

// Route implements Router.
func (t *TableRouter) Route(p *Parcel) (chuteID, error) {
	chute, ok := t.table[p.Town]
	if !ok {
		return 0, fmt.Errorf("%w: %s", ErrNoRoute, p.Town)
	}
	return chute, nil
}

/* Learn implements Router. */
func (t *TableRouter) Learn(
	town string,
	chute chuteID,
) {
	t.table[town] = chute
	if chute > t.last {
		t.last = chute
	}
}

func (t *TableRouter) Towns() []string {
	towns := make([]string, 0, len(t.table))
	for town := range t.table {
		towns = append(towns, town)
	}
	sort.Strings(towns)
	return towns
}

func (t *TableRouter) String() string {
	return "table{" + strings.Join(t.Towns(), ",") + "}"
}

// chute collects parcels until it is emptied.
type chute struct {
	id      chuteID
	parcels []*Parcel
	limit   Weight
}

// The receiver has no name here.

func (chute) Kind() string { return "gravity" }

// weight sums the parcels in the chute.
func (c *chute) weight() Weight {
	weights := make([]Weight, len(c.parcels))
	for i, p := range c.parcels {
		weights[i] = p.Weight
	}
	return Sum(weights...)
}

// drop puts a parcel in and says whether the chute is full.
func (c *chute) drop(p *Parcel) (full bool) {
	c.parcels = append(c.parcels, p)
	return c.weight() > c.limit || p.Class == Medical
}

// Batch is what leaves the hall in one car.
type Batch struct {
	Chute   chuteID
	Parcels []*Parcel
}

// Option changes a hall before it opens.
type Option func(*Hall)

// WithFilter lets only some parcels in.
func WithFilter(f Filter) Option {
	return func(h *Hall) {
		h.filters = append(h.filters, f)
	}
}

func WithLimit(w Weight) Option { return func(h *Hall) { h.limit = w } }

// Hall receives parcels and sends batches.
type Hall struct {
	router  Router
	filters []Filter
	limit   Weight
	chutes  map[chuteID]*chute
	lost    []*Parcel
	stats   *Counter[string, int]
	closed  bool
}

// NewHall opens a hall.
func NewHall(
	router Router,
	options ...Option,
) *Hall {
	h := &Hall{
		router: router,
		limit:  2 * tonne,
		chutes: map[chuteID]*chute{},
		stats:  NewCounter[string, int](),
	}
	for _, option := range options {
		option(h)
	}
	return h
}

// Accept puts one parcel on the belt.
//
// It gives a batch when the parcel filled its chute, otherwise nil:
//
//	if batch, err := h.Accept(p); batch != nil {
//		send(batch)
//	}
func (h *Hall) Accept(p *Parcel) (*Batch, error) {
	if h.closed {
		return nil, errClosed
	}
	if p.Weight > MaxWeight {
		h.lost = append(h.lost, p)
		return nil, fmt.Errorf("parcel %d: %w", p.ID, ErrTooHeavy)
	}
	for _, keep := range h.filters {
		if !keep(p) {
			h.stats.Add("filtered", 1)
			return nil, nil
		}
	}

	id, err := h.router.Route(p)
	switch {
	case errors.Is(err, ErrNoRoute):
		h.lost = append(h.lost, p)
		h.stats.Add("lost", 1)
		return nil, err
	case err != nil:
		return nil, err
	}

	c, ok := h.chutes[id]
	if !ok {
		c = &chute{id: id, limit: h.limit}
		h.chutes[id] = c
	}
	h.stats.Add(p.Town, 1)
	if !c.drop(p) {
		return nil, nil
	}
	delete(h.chutes, id)
	return &Batch{Chute: id, Parcels: c.parcels}, nil
}

// Close empties all chutes.
func (h *Hall) Close() []Batch {
	// byChute sorts batches by their chute.
	type byChute []Batch
	type (
		// summary is printed for each batch.
		summary struct {
			chute  chuteID
			weight Weight
		}
		printer interface {
			// print writes one line.
			print(s summary)
		}
	)

	var out printer // stays nil unless debugging
	batches := byChute{}
	for id, c := range h.chutes {
		batches = append(batches, Batch{Chute: id, Parcels: c.parcels})
		if out != nil {
			out.print(summary{chute: id, weight: c.weight()})
		}
	}
	sort.Slice(batches, func(i, j int) bool { return batches[i].Chute < batches[j].Chute })
	h.closed = true
	return batches
}

// Belt moves parcels between goroutines.
type Belt struct {
	in   chan *Parcel
	out  chan Batch
	errs chan error
	done chan empty
}

func NewBelt(size int) *Belt {
	const spare = 1
	if size < beltMin || size > beltMax {
		size = beltMax
	}
	return &Belt{
		in:   make(chan *Parcel, size),
		out:  make(chan Batch, size),
		errs: make(chan error, spare),
		done: make(chan empty),
	}
}

// Run feeds the hall until the belt is closed or the context ends.
//
//nolint:gocyclo // reads better in one piece
func (b *Belt) Run(ctx context.Context, h *Hall) {
	defer close(b.done)
	defer close(b.out)

	report := func(err error) {
		select {
		case b.errs <- err:
		default: // the reader is slow, drop it
		}
	}

loop:
	for {
		select {
		case <-ctx.Done():
			report(ctx.Err())
			break loop
		case p, ok := <-b.in:
			if !ok {
				break loop
			}
			batch, err := h.Accept(p)
			if err != nil {
				report(err)
				continue
			}
			if batch != nil {
				b.out <- *batch
			}
		}
	}

	for _, batch := range h.Close() {
		b.out <- batch
	}
}

// Put waits for room on the belt.
func (b *Belt) Put(p *Parcel) { b.in <- p }

// Close stops the belt; Run sends what is left.
func (b *Belt) Close() error {
	close(b.in)
	return nil
}

var (
	_ Closer       = (*Belt)(nil)
	_ fmt.Stringer = Weight(0)
	// rules drop parcels that nobody wants to carry.
	rules = []Filter{
		func(p *Parcel) bool { return p.Weight > 0 },
		func(p *Parcel) bool {
			return !strings.ContainsAny(p.Town, "{}")
		},
	}
	routes, sample = `
# town = chute
Köln=1
Łódź=2
Århus=3
`, 12
)

func init() {
	started = time.Now()
}

// A second init is allowed.
func init() {
	for i, rule := range rules {
		if rule == nil {
			panic(fmt.Sprintf("rule %d is nil", i))
		}
	}
}

// makeParcels creates parcels with predictable values.
func makeParcels(n int, towns []string) []*Parcel {
	parcels := make([]*Parcel, 0, n)
	for i := 0; i < n; i++ {
		p := &Parcel{
			ID:     i + 1,
			Town:   towns[i%len(towns)],
			Weight: Weight((i*7919)%40_000 + 1),
			Class:  Class(i % 3),
		}
		if i%10 == 9 {
			p.Class = Medical
		}
		parcels = append(parcels, p)
	}
	return parcels
}

// describe writes one line per batch.
func describe(w io.Writer, batch Batch) error {
	var b strings.Builder
	fmt.Fprintf(&b, "chute %d {", batch.Chute)
	for i, p := range batch.Parcels {
		if i > 0 {
			b.WriteString(", ")
		}
		fmt.Fprintf(&b, "#%d %s %v (%v)", p.ID, p.Town, p.Weight, p.Class)
	}
	b.WriteString("}\n")
	_, err := io.WriteString(w, b.String())
	return err
}

func run(out io.Writer) error {
	router, err := NewTableRouter(strings.NewReader(routes))
	if err != nil {
		return err
	}
	options := []Option{WithLimit(60 * kilo)}
	for _, rule := range rules {
		options = append(options, WithFilter(rule))
	}
	hall := NewHall(router, options...)
	belt := NewBelt(config.Workers * 4)

	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	go belt.Run(ctx, hall)
	go func() {
		defer belt.Close()
		for _, p := range makeParcels(sample, append(router.Towns(), "nowhere")) {
			belt.Put(p)
		}
	}()

	for batch := range belt.out {
		if err := describe(out, batch); err != nil {
			return err
		}
	}
	<-belt.done
	for _, pair := range hall.stats.Top(3) {
		fmt.Fprintf(out, "%-10s %d\n", pair.Key, pair.Value)
	}
	finished = time.Now()
	return nil
}

func main() {
	fmt.Print(banner)
	if err := run(os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(1)
	}
	fmt.Fprintln(os.Stderr, finished.Sub(started).Round(time.Millisecond))
} // end of the program
