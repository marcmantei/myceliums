//! The methods of a language's own types, by name.
//!
//! `payload.items()` on a value of unknown type may be the project's only
//! `items`. More often it is a dict's. A name in these lists is therefore no
//! evidence for a method of the project.
//!
//! The lists hold the methods of the types whose values programs pass around
//! everywhere, without the rarely used ones, and without what is called on the
//! type itself (`datetime.now()`): on a value, `clock.now()` is the project's.
//! They come from Python's `dir()`, the prototypes in Node.js and the stable
//! methods in the source of Rust's library.

use std::collections::HashSet;
use std::sync::LazyLock;

/// Whether a type of the language itself has a method `name`. `family` is a
/// [`language_family`](super::language_family); of one without a list this
/// knows nothing.
pub(super) fn is_library_method(family: &str, name: &str) -> bool {
    static PYTHON_NAMES: LazyLock<HashSet<&str>> = LazyLock::new(|| names(PYTHON));
    static JAVASCRIPT_NAMES: LazyLock<HashSet<&str>> = LazyLock::new(|| names(JAVASCRIPT));
    static RUST_NAMES: LazyLock<HashSet<&str>> = LazyLock::new(|| names(RUST));
    match family {
        "python" => PYTHON_NAMES.contains(name),
        "js" => JAVASCRIPT_NAMES.contains(name),
        "rs" => RUST_NAMES.contains(name),
        _ => false,
    }
}

/// The names in `list`, a text of `type, type: method method …`. A method that
/// several types have is listed with the first.
fn names(list: &'static str) -> HashSet<&'static str> {
    let is_method = |word: &&str| !word.ends_with([',', ':']);
    list.split_whitespace().filter(is_method).collect()
}

const PYTHON: &str = "
    str: capitalize casefold center count encode endswith expandtabs find format format_map
        index isalnum isalpha isascii isdecimal isdigit isidentifier islower isnumeric
        isprintable isspace istitle isupper join ljust lower lstrip partition removeprefix
        removesuffix replace rfind rindex rjust rpartition rsplit rstrip split splitlines
        startswith strip swapcase title translate upper zfill
    bytes, bytearray: append clear copy decode extend hex insert pop remove resize reverse
        take_bytes
    list, tuple, deque: appendleft extendleft popleft rotate sort
    dict: get items keys popitem setdefault update values
    set, frozenset: add difference difference_update discard intersection intersection_update
        isdisjoint issubset issuperset symmetric_difference symmetric_difference_update union
    int, float: as_integer_ratio bit_count bit_length conjugate is_integer to_bytes
    generators: close send throw
    files: fileno flush getvalue isatty peek read read1 readable readinto readline readlines
        seek seekable tell truncate writable write writelines
    re: end expand findall finditer fullmatch group groupdict groups match search span start sub
        subn
    exceptions: add_note with_traceback
    Path: absolute as_posix as_uri chmod exists expanduser glob is_absolute is_dir is_file
        is_relative_to is_symlink iterdir joinpath lstat mkdir move open read_bytes read_text
        readlink relative_to rename resolve rglob rmdir stat symlink_to touch unlink walk
        with_name with_stem with_suffix write_bytes write_text
    datetime, date, time, timedelta: astimezone ctime date isoformat strftime time timestamp
        total_seconds weekday
    Thread, Event, Lock, Condition: acquire is_alive is_set locked notify notify_all release set
        wait wait_for
    Logger: addHandler critical debug error exception filter info isEnabledFor log removeHandler
        setLevel warning
    Future, Executor: add_done_callback cancel cancelled done map result running set_exception
        set_result shutdown submit
    Popen: communicate kill poll send_signal terminate
    Queue: empty full get_nowait put put_nowait qsize task_done
";

const JAVASCRIPT: &str = "
    Object: hasOwnProperty isPrototypeOf propertyIsEnumerable toLocaleString toString valueOf
    Function: apply bind call
    String: at charAt charCodeAt codePointAt concat endsWith includes indexOf isWellFormed
        lastIndexOf localeCompare match matchAll normalize padEnd padStart repeat replace
        replaceAll search slice split startsWith substr substring toLocaleLowerCase
        toLocaleUpperCase toLowerCase toUpperCase toWellFormed trim trimEnd trimLeft trimRight
        trimStart
    Number: toExponential toFixed toPrecision
    RegExp: compile exec test
    Array: copyWithin entries every fill filter find findIndex findLast findLastIndex flat
        flatMap forEach join keys map pop push reduce reduceRight reverse set shift some sort
        splice subarray toReversed toSorted toSpliced unshift values with
    Map, Set: add clear delete difference get getOrInsert getOrInsertComputed has intersection
        isDisjointFrom isSubsetOf isSupersetOf symmetricDifference union
    iterators: drop next return take throw toArray
    Promise: catch finally then
    Date: getDate getDay getFullYear getHours getMilliseconds getMinutes getMonth getSeconds
        getTime getTimezoneOffset getUTCDate getUTCDay getUTCFullYear getUTCHours
        getUTCMilliseconds getUTCMinutes getUTCMonth getUTCSeconds getYear setDate setFullYear
        setHours setMilliseconds setMinutes setMonth setSeconds setTime setUTCDate
        setUTCFullYear setUTCHours setUTCMilliseconds setUTCMinutes setUTCMonth setUTCSeconds
        setYear toDateString toGMTString toISOString toJSON toLocaleDateString
        toLocaleTimeString toTemporalInstant toTimeString toUTCString
    URLSearchParams, Headers, FormData: append getAll getSetCookie
    Request, Response, Blob: arrayBuffer blob bytes clone formData json stream text textStream
    ReadableStream: cancel getReader pipeThrough pipeTo tee
    EventTarget, AbortController: abort addEventListener dispatchEvent removeEventListener
    TextEncoder, TextDecoder: decode encode encodeInto
";

const RUST: &str = "
    conversions, comparisons: as_mut as_ref borrow borrow_mut clamp clone clone_from clone_into
        cmp deref eq extend fmt ge gt hash into into_iter le lt max min ne partial_cmp to_owned
        to_string try_into
    Iterator: all any by_ref chain cloned collect copied count cycle enumerate filter filter_map
        find find_map flat_map flatten fold for_each fuse inspect is_sorted is_sorted_by
        is_sorted_by_key last map map_while max_by max_by_key min_by min_by_key next next_back
        next_if nth nth_back partition peek peek_mut peekable position product reduce rev rfind
        rfold rposition scan size_hint skip skip_while step_by sum take take_while try_fold
        try_for_each try_rfold unzip zip
    Option: and and_then as_deref as_deref_mut as_mut_slice as_slice expect get_or_insert
        get_or_insert_with insert is_none is_none_or is_some is_some_and iter iter_mut map_or
        map_or_default map_or_else ok_or ok_or_else or or_else replace take_if transpose unwrap
        unwrap_or unwrap_or_default unwrap_or_else xor
    Result: err expect_err inspect_err is_err is_err_and is_ok is_ok_and map_err ok unwrap_err
    bool: then then_some toggle
    char, str, String: as_bytes as_bytes_mut as_mut_str as_ptr as_str bytes capacity
        ceil_char_boundary char_indices chars clear contains drain encode_utf8 ends_with
        eq_ignore_ascii_case extend_from_within floor_char_boundary get get_mut insert_str
        into_boxed_bytes into_boxed_str into_bytes into_string is_alphabetic is_alphanumeric
        is_ascii is_char_boundary is_control is_digit is_empty is_lowercase is_numeric
        is_uppercase is_whitespace leak len len_utf8 lines match_indices matches parse pop push
        push_str remove repeat replace_range replacen reserve reserve_exact retain
        rmatch_indices rmatches rsplit rsplit_once rsplit_terminator rsplitn shrink_to
        shrink_to_fit split split_at split_at_checked split_at_mut split_at_mut_checked
        split_inclusive split_off split_once split_terminator split_whitespace splitn
        starts_with strip_prefix strip_suffix to_lowercase to_uppercase trim trim_ascii trim_end
        trim_end_matches trim_left trim_left_matches trim_matches trim_prefix trim_right
        trim_right_matches trim_start trim_start_matches trim_suffix truncate try_reserve
        try_reserve_exact
    slices, Vec, VecDeque: append array_windows as_array as_mut_slices as_slices back back_mut
        binary_search binary_search_by binary_search_by_key chunk_by chunk_by_mut chunks
        clone_from_slice concat copy_from_slice copy_within dedup dedup_by dedup_by_key
        extend_from_slice extract_if fill fill_with first first_mut front front_mut insert_mut
        into_boxed_slice into_flattened into_vec join last_mut make_contiguous partition_point
        pop_back pop_front pop_if push_back push_back_mut push_front push_front_mut push_mut
        range resize resize_with retain_back retain_mut reverse rotate_left rotate_right
        rsplit_mut rsplitn_mut set_len sort sort_by sort_by_cached_key sort_by_key sort_unstable
        sort_unstable_by sort_unstable_by_key splice split_first split_first_mut
        split_inclusive_mut split_last split_last_mut split_mut splitn_mut swap swap_remove
        swap_with_slice to_vec windows
    maps: and_modify contains_key entry first_entry first_key_value get_key_value hasher
        insert_entry into_keys into_mut into_values key keys last_entry last_key_value
        or_default or_insert or_insert_with pop_first pop_last remove_entry values values_mut
    sets, BinaryHeap: difference intersection into_sorted_vec is_disjoint is_subset is_superset
        symmetric_difference union
    numbers: abs ceil checked_add checked_div checked_mul checked_sub div_euclid exp floor
        is_finite is_infinite is_nan is_normal is_sign_negative is_sign_positive is_subnormal ln
        log log10 log2 mul_add pow powf powi rem_euclid round saturating_add saturating_mul
        saturating_sub signum sqrt to_be_bytes to_bits to_degrees to_le_bytes to_ne_bytes
        to_radians trunc wrapping_add wrapping_mul wrapping_sub
    Cell, RefCell, OnceLock, Mutex, RwLock: get_or_init into_inner lock read set try_borrow
        try_borrow_mut try_lock try_read try_with try_write update wait with with_borrow
        with_borrow_mut write
    atomics: compare_exchange compare_exchange_weak fetch_add fetch_and fetch_or fetch_sub
        fetch_update load store try_update
    channels: recv recv_timeout send try_iter try_recv try_send
    Path, OsStr: ancestors as_path canonicalize components display exists extension file_name
        file_stem has_root into_path_buf is_absolute is_dir is_file is_relative is_symlink
        metadata parent read_dir read_link set_extension set_file_name symlink_metadata
        to_path_buf to_str to_string_lossy try_exists with_extension with_file_name
    files: accessed create create_new created file_type modified open path permissions
        set_modified set_permissions set_times sync_all sync_data try_clone unlock
    Read, Write, Seek: consume fill_buf flush read_exact read_line read_to_end read_to_string
        read_until rewind seek seek_relative stream_position write_all write_char write_fmt
        write_str
    Error: cause description downcast downcast_mut downcast_ref get_ref kind raw_os_error source
    Command, Child, ExitStatus, JoinHandle: arg args code current_dir env env_clear env_remove
        envs get_args get_current_dir get_envs get_program is_finished kill output spawn status
        stderr stdin stdout success try_wait wait_with_output
    Duration, Instant: as_micros as_millis as_nanos as_secs as_secs_f32 as_secs_f64
        checked_duration_since duration_since elapsed is_zero saturating_duration_since
        subsec_micros subsec_millis subsec_nanos
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lists_hold_methods_and_no_types() {
        for list in [PYTHON, JAVASCRIPT, RUST] {
            let is_method = |name: &&str| name.starts_with(|c: char| c.is_ascii_lowercase());
            let others: Vec<_> = names(list).into_iter().filter(|n| !is_method(n)).collect();
            assert!(others.is_empty(), "{others:?}");
        }
    }

    #[test]
    fn a_name_belongs_to_the_languages_whose_types_have_it() {
        assert!(is_library_method("python", "items") && !is_library_method("js", "items"));
        assert!(is_library_method("js", "toString") && !is_library_method("rs", "toString"));
        assert!(is_library_method("rs", "unwrap_or_else"));
        // What is called on the type is no method of a value.
        assert!(is_library_method("python", "isoformat") && !is_library_method("python", "now"));
        // No types, no list.
        assert!(!is_library_method("python", "dict") && !is_library_method("go", "items"));
    }
}
