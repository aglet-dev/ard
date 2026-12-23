/*
 * Trail diary for Android: hikes are recorded, kept in a small store,
 * and shown on screens built with Compose.
 */
@file:Suppress("unused", "TooManyFunctions")
@file:JvmName("TrailDiary")

package demo.trails

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.tooling.preview.Preview
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch
import java.time.Duration as JavaDuration
import java.util.*

private const val EARTH_RADIUS = 6_371_000.0

/** Name of the file on the device. */
@VisibleForTesting
internal const val DATABASE_NAME = "trails.db"

// A plain comment is no documentation.
val LocalUnits = staticCompositionLocalOf { Units.Metric }

@Volatile
private var startedScreens: Int = 0

typealias OnHike = (Hike) -> Unit

/** Hikes by the day on which they started. */
typealias Index<K> = SortedMap<K, List<Hike>>

/** Marks code that the recording service calls. */
@Retention(AnnotationRetention.BINARY)
@Target(
    AnnotationTarget.FUNCTION,
    AnnotationTarget.CLASS,
)
annotation class TimerThread

@Preview(name = "phone", device = "spec:width=360dp,height=640dp")
@Preview(name = "tablet", device = "spec:width=1280dp,height=800dp")
annotation class DevicePreviews

enum class Units {
    Metric,
    Imperial,
}

/**
 * How hard a hike is.
 *
 * The factor is what the planner multiplies walking time by.
 */
enum class Difficulty(val factor: Double) {
    /** For everybody. */
    EASY(1.0),
    MEDIUM(1.25),

    /** Needs experience, so the label is a warning. */
    HARD(1.6) {
        override fun label(): String = "hard!"
    },
    ;

    open fun label(): String = name.lowercase()

    val isDemanding: Boolean
        get() = factor > 1.2

    companion object {
        val DEFAULT = EASY

        fun parse(text: String): Difficulty? =
            entries.firstOrNull { it.name.equals(text, ignoreCase = true) }
    }
}

/** A length, without the cost of an object. */
@JvmInline
value class Meters(val value: Double) : Comparable<Meters> {
    val kilometers: Double get() = value / 1000

    operator fun plus(other: Meters) = Meters(value + other.value)

    override operator fun compareTo(other: Meters): Int =
        value.compareTo(other.value)
}

data class Position(
    val latitude: Double,
    val longitude: Double,
    // Not every phone knows it.
    val altitude: Double? = null,
) {
    /** Along the surface, which is close enough for a hike. */
    fun distanceTo(other: Position): Meters {
        val latitudes = Math.toRadians(other.latitude - latitude)
        val longitudes = Math.toRadians(other.longitude - longitude)
        fun half(angle: Double): Double {
            val sine = Math.sin(angle / 2)
            return sine * sine
        }
        val a = half(latitudes) + Math.cos(Math.toRadians(latitude)) *
            Math.cos(Math.toRadians(other.latitude)) * half(longitudes)
        return Meters(2 * EARTH_RADIUS * Math.asin(Math.sqrt(a)))
    }
}

data class Hike(
    val id: String = UUID.randomUUID().toString(),
    val title: String,
    val difficulty: Difficulty = Difficulty.DEFAULT,
    val track: List<Position> = emptyList(),
    val duration: JavaDuration = JavaDuration.ZERO,
)

/** Sum of the distances between neighbours. */
val Hike.length: Meters
    get() = track.zipWithNext { a, b -> a.distanceTo(b) }
        .fold(Meters(0.0)) { sum, part -> sum + part }

val List<Hike>.newest: Hike? get() = lastOrNull()

fun Hike.toEntity() = HikeEntity(id, title, difficulty.name)

fun HikeEntity.toHike(): Hike {
    return Hike(id = id, title = title, difficulty = Difficulty.parse(difficulty)!!)
}

internal inline fun <reified T : Any> T?.orElse(fallback: () -> T): T =
    this ?: fallback()

private fun Map.Entry<String, Hike>.describe() = "$key: ${value.title}"

fun (() -> Unit).repeated(times: Int) {
    for (round in 0 until times) this()
}

data class HikeEntity(val id: String, val title: String, val difficulty: String)

/** What a request can end with. */
sealed interface TrailResult<out T> {
    data class Success<T>(val value: T) : TrailResult<T>

    data class Failure(val cause: Throwable) : TrailResult<Nothing> {
        val message: String
            get() {
                return cause.message ?: "unknown"
            }
    }

    data object Loading : TrailResult<Nothing>
}

interface TrailStore {
    /** Newest last. */
    val hikes: Flow<List<Hike>>

    val isReadOnly: Boolean
        get() = false

    suspend fun save(hike: Hike)

    suspend fun delete(id: String): Boolean = false
}

fun interface HikeFilter {
    fun accepts(hike: Hike): Boolean

    companion object Factory {
        @JvmStatic
        fun longerThan(length: Meters) = HikeFilter { it.length > length }
    }
}

abstract class Recorder(protected val clock: () -> Long) {
    abstract val name: String

    protected abstract fun onPosition(position: Position)

    private var startedAt = 0L
    protected val positions = mutableListOf<Position>()

    /** Changes only through [start] and [stop]. */
    var state: State = State.Idle
        private set(value) {
            field = value
            listeners.forEach { it(value) }
        }

    var note: String? = null
        private set

    val elapsed: Long
        // Not running: nothing has passed.
        get() = if (state == State.Running) clock() - startedAt else 0

    private val listeners by lazy { mutableListOf<(State) -> Unit>() }

    constructor() : this(System::currentTimeMillis)

    /** For tests, which move the time themselves. */
    constructor(fixed: Long, note: String) : this({ fixed }) {
        this.note = note
    }

    init {
        require(clock() >= 0) { "the clock is wrong" }
    }

    @TimerThread
    fun start() {
        startedAt = clock()
        state = State.Running
    }

    fun stop(): List<Position> {
        state = State.Idle
        return positions.toList().also { positions.clear() }
    }

    enum class State { Idle, Running }

    inner class Session(private val label: String) : AutoCloseable {
        override fun close() {
            println("$label took $elapsed ms")
        }
    }
}

// Everything below runs on the phone only.
class GpsRecorder(
    private val source: PositionSource,
    clock: () -> Long,
) : Recorder(clock), PositionSource by source {
    override val name = "gps"

    private val callback = object : PositionSource.Callback {
        private var skipped = 0

        override fun onFix(position: Position) {
            if (position.altitude == null) skipped++
            onPosition(position)
        }

        override fun onLost() = Unit
    }

    override fun onPosition(position: Position) {
        val last = positions.lastOrNull()
        if (last == null || last.distanceTo(position) > Meters(2.0)) {
            positions += position
        }
    }

    fun listen(): AutoCloseable {
        source.register(callback)
        return object : AutoCloseable {
            override fun close() {
                source.unregister(callback)
            }
        }
    }
}

interface PositionSource {
    fun register(callback: Callback)
    fun unregister(callback: Callback)

    interface Callback {
        fun onFix(position: Position)
        fun onLost()
    }
}

/** Keeps everything until the process ends. */
object MemoryStore : TrailStore {
    private const val LIMIT = 500

    private val saved = MutableStateFlow(emptyList<Hike>())
    private var writes = 0

    override val hikes: Flow<List<Hike>> = saved

    val size: Int
        get() = saved.value.size

    override suspend fun save(hike: Hike) {
        writes++
        saved.value = (saved.value.filter { it.id != hike.id } + hike).takeLast(LIMIT)
    }

    override suspend fun delete(id: String): Boolean {
        val before = saved.value
        saved.value = before.filterNot { it.id == id }
        return saved.value.size < before.size
    }
}

object Routes {
    const val HIKES = "hikes"
    const val HIKE = "hike/{id}"

    fun hike(id: String) = "hike/$id"
}

data class HikesUiState(
    val hikes: List<Hike> = emptyList(),
    val query: String = "",
    val isLoading: Boolean = true,
)

@HiltViewModel
class HikesViewModel @Inject constructor(
    private val store: TrailStore,
    @Named("default") private val filter: HikeFilter?,
) : ViewModel() {
    private val query = MutableStateFlow("")
    private val _selected = MutableStateFlow<Hike?>(null)
    val selected: StateFlow<Hike?> = _selected.asStateFlow()

    var isEditing by mutableStateOf(false)

    /** What the list shows. */
    val uiState: StateFlow<HikesUiState> = combine(store.hikes, query) { hikes, query ->
        HikesUiState(
            hikes = hikes.filter { filter?.accepts(it) ?: true && query in it.title },
            query = query,
            isLoading = false,
        )
    }.stateIn(
        scope = viewModelScope,
        started = SharingStarted.WhileSubscribed(5_000),
        initialValue = HikesUiState(),
    )

    val isReadOnly: StateFlow<Boolean> =
        store.watch()
            .stateIn(viewModelScope, SharingStarted.Eagerly, store.isReadOnly)

    // One line needs no entry of its own.
    private val requests = Channel<String>(capacity = 8)

    fun search(text: String) {
        query.value = text.trim()
    }

    fun select(hike: Hike?) { _selected.value = hike }

    fun delete(hike: Hike, onDone: (Boolean) -> Unit = {}) = viewModelScope.launch {
        val isGone = runCatching { store.delete(hike.id) }.getOrDefault(false)
        onDone(isGone)
    }
}

class MainActivity : ComponentActivity() {
    private lateinit var recorder: Recorder
    private val model: HikesViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        startedScreens += 1
        setContent {
            TrailTheme {
                HikesRoute(model, onOpen = { hike -> model.select(hike) })
            }
        }
    }

    override fun onDestroy() {
        if (::recorder.isInitialized) recorder.stop()
        super.onDestroy()
    }

    private companion object {
        const val TAG = "MainActivity"
    }
}

@Composable
fun TrailTheme(
    units: Units = Units.Metric,
    content: @Composable () -> Unit,
) {
    androidx.compose.runtime.CompositionLocalProvider(LocalUnits provides units) {
        content()
    }
}

/** Connects the screen to its state. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun HikesRoute(
    model: HikesViewModel,
    onOpen: OnHike,
    modifier: Modifier = Modifier,
) {
    val state by model.uiState.collectAsStateWithLifecycle()
    var expanded by remember { mutableStateOf(false) }
    HikesScreen(
        state = state,
        onOpen = onOpen,
        header = if (expanded) ({ Text("All hikes") }) else null,
        modifier = modifier,
    )
}

@Composable
private fun HikesScreen(
    state: HikesUiState,
    onOpen: OnHike,
    header: (@Composable () -> Unit)?,
    modifier: Modifier = Modifier,
    footer: @Composable ColumnScope.() -> Unit = {},
) {
    Column(modifier) {
        header?.invoke()
        LazyColumn(contentPadding = PaddingValues(vertical = 8.dp)) {
            items(state.hikes, key = { it.id }) { hike ->
                HikeRow(hike, Modifier.clickable { onOpen(hike) })
            }
            if (state.hikes.isEmpty() && !state.isLoading) {
                item { Text(text = "Nothing yet") }
            }
        }
        footer()
    }
}

@Composable
private fun HikeRow(hike: Hike, modifier: Modifier = Modifier) {
    @Composable
    fun Label(text: String) = Text(text, style = MaterialTheme.typography.labelSmall)

    val length = when (LocalUnits.current) {
        Units.Metric -> "%.1f km".format(hike.length.kilometers)
        Units.Imperial -> "%.1f mi".format(hike.length.kilometers / 1.609)
    }
    Column(modifier.padding(horizontal = 16.dp)) {
        Text(hike.title)
        Label("$length, ${hike.difficulty.label()}")
    }
}

private fun Modifier.warning(difficulty: Difficulty): Modifier = when {
    difficulty.isDemanding -> background(Color.Red)
    else -> this
}

@DevicePreviews
@Composable
private fun HikesPreview() {
    TrailTheme {
        HikesScreen(HikesUiState(isLoading = false), onOpen = {}, header = null)
    }
}

@Preview(showBackground = true)
@Preview(showBackground = true, fontScale = 1.5f)
@Composable
private fun HikeRowPreview() {
    HikeRow(Hike(title = "Ridge", difficulty = Difficulty.HARD))
}

class RecorderTest {
    @get:Rule
    val rule = MainDispatcherRule()

    @Test
    fun `stopping empties the track`() = runTest {
        val recorder = FakeRecorder()
        recorder.start()
        assertEquals(emptyList<Position>(), recorder.stop())
    }

    private class FakeRecorder : Recorder(0, "test") {
        override val name: String = "fake"
        override fun onPosition(position: Position) = Unit
    }
}

/** Prints a summary, to try things out without a phone. */
suspend fun main() {
    val hikes = listOf(
        Hike(title = "Lake", track = listOf(Position(47.0, 11.0), Position(47.01, 11.02))),
        Hike(title = "Summit", difficulty = Difficulty.HARD),
    )
    hikes.forEach { MemoryStore.save(it) }
    MemoryStore.hikes.map { it.size }.collect { count ->
        println(
            """
            |$count hikes in $DATABASE_NAME
            |{ not a block }
            """.trimMargin(),
        )
    }
}
