//
//  Tide tables for iOS: stations are loaded, kept in a store,
//  and shown with SwiftUI.
//

import Combine
import Foundation
import Observation
import OSLog
import SwiftUI

#if canImport(UIKit)
import UIKit
#endif

private let log = Logger(subsystem: "demo.tides", category: "store")

/// Older tables are loaded again.
let maximumAge: TimeInterval = 6 * 60 * 60

// A plain comment is no documentation.
@MainActor
var openedScreens = 0

var isPad: Bool {
    UIDevice.current.userInterfaceIdiom == .pad
}

typealias Completion<Value> = (Result<Value, TideError>) -> Void

/// What can go wrong between the server and the screen.
enum TideError: LocalizedError, Equatable {
    case offline
    /// The server answered with something else.
    case status(Int)
    case decoding(String), cancelled

    var errorDescription: String? {
        switch self {
        case .offline: return "No connection"
        case .status(let code): return "The server said \(code)"
        case .decoding(let field): return "Cannot read “\(field)”"
        case .cancelled: return nil
        }
    }

    static func == (lhs: TideError, rhs: TideError) -> Bool {
        lhs.errorDescription == rhs.errorDescription
    }
}

/**
 * Which way the water goes.
 */
@frozen
public enum Level: String, Codable, CaseIterable {
    case high, low

    static let usual: Level = .high

    public var symbolName: String { self == .high ? "arrow.up" : "arrow.down" }

    mutating func toggle() {
        self = self == .high ? .low : .high
    }
}

indirect enum Expression {
    case number(Double)
    case sum(Expression, Expression)

    func evaluate() -> Double {
        switch self {
        case let .number(value): value
        case let .sum(left, right): left.evaluate() + right.evaluate()
        }
    }
}

/// One turn of the tide.
struct Tide: Identifiable, Hashable, Codable, Sendable {
    let id: UUID
    let time: Date
    var height: Measurement<UnitLength>
    var level: Level = .usual

    enum CodingKeys: String, CodingKey {
        case id, time, height
        case level = "type"
    }
}

struct Station: Identifiable {
    let id: String
    var name: String
    var tides: [Tide] = []

    /// Shared, because making one is slow.
    private static let formatter: DateFormatter = {
        let formatter = DateFormatter()
        formatter.dateStyle = .none
        formatter.timeStyle = .short
        return formatter
    }()

    static var created = 0

    var isEmpty: Bool { tides.isEmpty }

    var title: String {
        get { name.capitalized }
        set {
            name = newValue.lowercased()
        }
    }

    /// Counted for the list of favorites.
    var visits = 0 {
        willSet { log.debug("\(newValue) visits") }
        didSet {
            if visits < oldValue { visits = oldValue }
        }
    }

    init(id: String, name: String) {
        self.id = id
        self.name = name
        Self.created += 1
    }

    /// Fails without a name.
    init?(line: String) {
        let parts = line.split(separator: ";")
        guard parts.count == 2, let id = parts.first, let name = parts.last else {
            return nil
        }
        self.init(id: String(id), name: String(name))
    }

    subscript(day: Date) -> [Tide] {
        tides.filter { Calendar.current.isDate($0.time, inSameDayAs: day) }
    }

    subscript(index index: Int) -> Tide {
        get { tides[index] }
        set(tide) { tides[index] = tide }
    }

    func next(
        after date: Date = .now, // usually
        level: Level? = nil
    ) -> Tide? {
        func fits(_ tide: Tide) -> Bool {
            tide.time > date && (level == nil || tide.level == level)
        }
        return tides.first(where: fits)
    }

    func describe(_ tide: Tide) -> String {
        "\(Self.formatter.string(from: tide.time)): \(tide.height.formatted())"
    }
}

/// Where the tables come from.
protocol TideService: AnyObject, Sendable {
    associatedtype Page: Collection where Page.Element == Tide

    var baseURL: URL { get }
    /// Empty for guests.
    var token: String? { get set }

    init(baseURL: URL)

    func stations() async throws -> [Station]
    func tides(for station: Station, page: Int) async throws -> Page
}

extension TideService {
    func firstPage(for station: Station) async throws -> Page {
        try await tides(for: station, page: 0)
    }
}

final class HTTPTideService: TideService, @unchecked Sendable {
    let baseURL: URL
    var token: String?
    private let session: URLSession

    private lazy var decoder: JSONDecoder = {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .iso8601
        return decoder
    }()

    required init(baseURL: URL) {
        self.baseURL = baseURL
        self.session = .shared
    }

    convenience init(host: String) throws {
        guard let url = URL(string: "https://\(host)") else { throw TideError.offline }
        self.init(baseURL: url)
    }

    deinit {
        session.invalidateAndCancel()
    }

    func stations() async throws -> [Station] {
        let lines = try await load([String].self, from: "stations")
        return lines.compactMap(Station.init(line:))
    }

    func tides(for station: Station, page: Int) async throws -> [Tide] {
        try await load([Tide].self, from: "stations/\(station.id)/tides?page=\(page)")
    }

    private func load<Value: Decodable>(
        _ type: Value.Type,
        from path: String
    ) async throws -> Value where Value: Sendable {
        var request = URLRequest(url: baseURL.appending(path: path))
        if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
        let (data, response) = try await session.data(for: request)
        if let status = (response as? HTTPURLResponse)?.statusCode, status != 200 {
            throw TideError.status(status)
        }
        do {
            return try decoder.decode(type, from: data)
        } catch let error as DecodingError {
            throw TideError.decoding(String(describing: error))
        }
    }
}

/// Tables by station, for one run of the app.
actor TideCache {
    static let shared = TideCache()

    private struct Entry {
        let tides: [Tide]
        let loaded: Date
        var isFresh: Bool { -loaded.timeIntervalSinceNow < maximumAge }
    }

    private var entries: [Station.ID: Entry] = [:]

    func tides(for id: Station.ID) -> [Tide]? {
        guard let entry = entries[id], entry.isFresh else { return nil }
        return entry.tides
    }

    func store(_ tides: [Tide], for id: Station.ID) {
        entries[id] = Entry(tides: tides, loaded: .now)
    }

    nonisolated var name: String { "tides" }
}

@MainActor
@Observable
final class StationsModel {
    private(set) var stations: [Station] = []
    var query = ""
    @ObservationIgnored private var task: Task<Void, Never>?
    private let service: any TideService

    /// What the search leaves.
    var visible: [Station] {
        guard !query.isEmpty else { return stations }
        return stations.filter { $0.name.localizedStandardContains(query) }
    }

    init(service: any TideService) {
        self.service = service
    }

    @discardableResult
    func reload() async -> Bool {
        do {
            stations = try await service.stations()
            return true
        } catch is CancellationError {
            return false
        } catch {
            log.error("\(error.localizedDescription)")
            return false
        }
    }

    func refreshLater(_ completion: @escaping Completion<Int> = { _ in }) {
        task?.cancel()
        task = Task { [weak self] in
            try? await Task.sleep(for: .seconds(2))
            guard let self, await self.reload() else {
                completion(.failure(.cancelled))
                return
            }
            completion(.success(self.stations.count))
        }
    }
}

/// The same for screens that still use Combine.
class StationsPublisher: NSObject, ObservableObject {
    @Published var stations: [Station] = []
    @Published private(set) var isLoading = false
    private var cancellables = Set<AnyCancellable>()

    lazy var names: AnyPublisher<[String], Never> = $stations
        .map { stations in stations.map(\.name) }
        .removeDuplicates()
        .eraseToAnyPublisher()

    private let queue = DispatchQueue(
        label: "demo.tides.stations",
        qos: .utility
    )

    @available(iOS 18, *)
    var isPaused = false

    @objc func observe(_ sender: Any?) {
        names
            .sink { log.info("\($0.count) stations") }
            .store(in: &cancellables)
    }

    class func make() -> StationsPublisher { StationsPublisher() }
}

struct StationsView: View {
    @State private var model: StationsModel
    @State private var selection: Station.ID?
    @Environment(\.dismiss) private var dismiss
    @AppStorage("metric") private var isMetric = true

    init(service: any TideService) {
        _model = State(initialValue: StationsModel(service: service))
    }

    var body: some View {
        NavigationSplitView {
            List(model.visible, selection: $selection) { station in
                StationRow(station: station) {
                    selection = station.id
                }
            }
            .searchable(text: $model.query)
            .overlay {
                if model.visible.isEmpty {
                    ContentUnavailableView.search
                }
            }
            .toolbar { toolbar }
        } detail: {
            if let station = model.stations.first(where: { $0.id == selection }) {
                TideList(station: station)
            }
        }
        .task { await model.reload() }
        .onChange(of: selection) { _, new in
            openedScreens += new == nil ? 0 : 1
        }
    }

    @ToolbarContentBuilder
    private var toolbar: some ToolbarContent {
        ToolbarItem(placement: .primaryAction) {
            Button("Reload", systemImage: "arrow.clockwise") {
                Task { await model.reload() }
            }
        }
        ToolbarItem(placement: .cancellationAction) {
            Button("Close", action: dismiss.callAsFunction)
        }
    }
}

private struct StationRow: View {
    let station: Station
    var onOpen: () -> Void = {}

    var body: some View {
        Button(action: onOpen) {
            HStack {
                Text(station.title).font(.headline)
                Spacer()
                nextTide
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel(Text("\(station.title), \(station.tides.count) tides"))
    }

    @ViewBuilder private var nextTide: some View {
        if let tide = station.next() {
            Label(station.describe(tide), systemImage: tide.level.symbolName)
        } else {
            Text("–")
        }
    }
}

struct TideList: View {
    let station: Station

    var body: some View {
        List {
            ForEach(Array(station.tides.enumerated()), id: \.element.id) { index, tide in
                row(tide, isFirst: index == 0)
            }
        }
        .navigationTitle(station.title)
    }

    @ViewBuilder
    private func row(_ tide: Tide, isFirst: Bool) -> some View {
        #if os(iOS)
        Text(station.describe(tide)).bold(isFirst)
        #else
        Text(station.describe(tide))
        #endif
    }
}

struct Card<Content: View>: View {
    @ViewBuilder var content: () -> Content

    var body: some View {
        content()
            .padding()
            .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 12))
    }
}

struct CardModifier: ViewModifier {
    func body(content: Content) -> some View {
        Card { content }
    }
}

extension View {
    /// Puts the view on a card.
    func card() -> some View {
        modifier(CardModifier())
    }
}

extension Station: Comparable {
    static func < (lhs: Station, rhs: Station) -> Bool { lhs.name < rhs.name }
}

extension Array where Element == Tide {
    var highest: Tide? {
        self.max { $0.height < $1.height }
    }
}

extension Notification.Name {
    static let tidesDidChange = Notification.Name("tidesDidChange")
}

// MARK: - Delegate
extension HTTPTideService: URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, didCreateTask task: URLSessionTask) {
        log.debug("\(task.taskIdentifier) started")
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didCompleteWithError error: (any Error)?
    ) {
        guard let error else { return }
        log.error("\(error.localizedDescription)")
    }
}

infix operator ~~: ComparisonPrecedence

/// Close enough for a table.
func ~~ (lhs: Double, rhs: Double) -> Bool {
    abs(lhs - rhs) < 0.01
}

func `default`<T>(_ value: T?, _ fallback: @autoclosure () -> T) -> T {
    value ?? fallback()
}

/// Checks an address while compiling.
@freestanding(expression)
public macro tideURL(_ text: String) -> URL = #externalMacro(module: "TideMacros", type: "URLMacro")

@main
struct TidesApp: App {
    private let service = HTTPTideService(baseURL: URL(string: "https://tides.example")!)

    var body: some Scene {
        WindowGroup {
            StationsView(service: service)
        }
    }
}

#if DEBUG
final class FakeService: TideService, @unchecked Sendable {
    let baseURL: URL
    var token: String?

    init(baseURL: URL) { self.baseURL = baseURL }

    func stations() async throws -> [Station] {
        [Station(id: "1", name: "harbor"), Station(id: "2", name: "lighthouse")]
    }

    func tides(for station: Station, page: Int) async throws -> [Tide] { [] }
}

#Preview("Stations") {
    StationsView(service: FakeService(baseURL: URL(filePath: "/")))
}

struct StationRow_Previews: PreviewProvider {
    static var previews: some View {
        StationRow(station: Station(id: "1", name: "harbor"))
            .previewLayout(.sizeThatFits)
    }
}
#endif
