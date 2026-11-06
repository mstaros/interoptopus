public partial class {{ name }}
{
    GCHandle _handle;
    IntPtr _data;
    ulong _len;
    {{ element_type }}[] _managed;
    // The caller's wrapper a call derived this view from; it stays alive as long as the view does.
    internal object? __keepAlive;
}


/// A {% if is_mut %}read/write{% else %}read-only{% endif %} view into a contiguous region
/// of <c>{{ element_type }}</c> elements.
///
/// Slices borrow data — they do not own it. If created from a managed array via
/// <see cref="From({{ element_type }}[])"/>, the array is pinned for the slice's
/// lifetime. Call <see cref="Dispose"/> when done to unpin the array.
/// If received from Rust, the slice points into Rust memory and is only valid
/// for the duration of the call.
{{ _types_docs_owned }}
[NativeMarshalling(typeof(MarshallerMeta))]
public partial class {{ name }} : IEnumerable<{{ element_type }}>, IDisposable
{
    /// The number of elements in this slice.
    public int Count { get { __AcquireBorrow(); try { return checked((int)_len); } finally { __ReleaseBorrow(); } } }

    // Positive values are active borrows; -1 means disposed or transferred.
    private int __borrowState;

    private void __AcquireBorrow()
    {
        while (true)
        {
            var state = global::System.Threading.Volatile.Read(ref __borrowState);
            ObjectDisposedException.ThrowIf(state < 0, this);
            if (global::System.Threading.Interlocked.CompareExchange(ref __borrowState, checked(state + 1), state) == state) return;
        }
    }

    private void __ReleaseBorrow() => global::System.Threading.Interlocked.Decrement(ref __borrowState);

    private void __Borrow(global::System.Collections.Generic.List<Action> releases)
    {
        ArgumentNullException.ThrowIfNull(releases);
        __AcquireBorrow();
        try { releases.Add(__ReleaseBorrow); }
        catch { __ReleaseBorrow(); throw; }
    }

    private bool __Close(bool disposing)
    {
        var state = global::System.Threading.Interlocked.CompareExchange(ref __borrowState, -1, 0);
        if (state > 0) throw new InvalidOperationException("Cannot dispose or transfer this value while it is borrowed by a call or slice.");
        if (state < 0 && !disposing) throw new ObjectDisposedException(GetType().Name);
        return state == 0;
    }


    /// Returns a <see cref="ReadOnlySpan{T}"/> over the underlying data without copying.
    public unsafe ReadOnlySpan<{{ element_type }}> ReadOnlySpan
    {
        {{ _fns_decorators_all | indent(width = 8) }}
        get
        {
            __AcquireBorrow();
            try { return _managed != null ? _managed.AsSpan() : new ReadOnlySpan<{{ element_type }}>(_data.ToPointer(), checked((int)_len)); }
            finally { __ReleaseBorrow(); }
        }
    }

{% if is_mut %}
    /// Returns a writable span over the borrowed memory without copying.
    public unsafe Span<{{ element_type }}> Span
    {
        get
        {
            __AcquireBorrow();
            try { return _managed != null ? _managed.AsSpan() : new Span<{{ element_type }}>(_data.ToPointer(), checked((int)_len)); }
            finally { __ReleaseBorrow(); }
        }
    }
{% endif %}

    // Called before a service call releases its native lifetime and borrow guards.
    internal {{ name }} __Copy() => From(ReadOnlySpan.ToArray());

    /// Gets {% if is_mut %}or sets {% endif %}the element at the given index.
    public unsafe {{ element_type }} this[int i]
    {
        {{ _fns_decorators_all | indent(width = 8) }}
        get
        {
            return ReadOnlySpan[i];
        }
{% if is_mut %}
        {{ _fns_decorators_all | indent(width = 8) }}
        set
        {
            Span[i] = value;
        }
{% endif %}
    }

    {{ _fns_decorators_all | indent }}
    {{ name }}() { }

    ~{{ name }}() { Dispose(); }

    /// Creates a slice from a raw pointer and length. The caller must ensure the
    /// memory remains valid for the lifetime of this slice.
    public static {{ name }} From(IntPtr data, ulong len)
    {
        if (len > int.MaxValue) throw new ArgumentOutOfRangeException(nameof(len));
        if (data == IntPtr.Zero && len != 0) throw new ArgumentException("Nonempty slices require a data pointer.", nameof(data));
        var rval = new {{ name }}();
        rval._data = data;
        rval._len = len;
        return rval;
    }

    /// Creates a slice by pinning a managed array. Call <see cref="Dispose"/> to unpin.
    {{ _fns_decorators_all | indent }}
    public static {{ name }} From({{ element_type }}[] managed)
    {
        ArgumentNullException.ThrowIfNull(managed);
        var rval = new {{ name }}();
        rval._managed = managed;
        rval._handle = GCHandle.Alloc(managed, GCHandleType.Pinned);
        rval._data = rval._handle.AddrOfPinnedObject();
        rval._len = (ulong) managed.Length;
        return rval;
    }

    {{ _fns_decorators_all | indent }}
    public IEnumerator<{{ element_type }}> GetEnumerator()
    {
        for (var i = 0; i < Count; ++i) { yield return this[i]; }
    }

    {{ _fns_decorators_all | indent }}
    IEnumerator IEnumerable.GetEnumerator() => GetEnumerator();

    /// Unpins the underlying managed array (if any) and invalidates this slice.
    {{ _fns_decorators_all | indent }}
    public void Dispose()
    {
        if (!__Close(disposing: true)) return;
        if (_handle.IsAllocated) _handle.Free();
        _data = IntPtr.Zero;
        _len = 0;
        __keepAlive = null;
        GC.SuppressFinalize(this);
    }

    {{ _fns_decorators_all | indent }}
    {{ _fns_decorators_internal | indent }}
    internal Unmanaged ToUnmanaged()
    {
        ObjectDisposedException.ThrowIf(global::System.Threading.Volatile.Read(ref __borrowState) < 0, this);
        var unmanaged = new Unmanaged();
        unmanaged._data = _data;
        unmanaged._len = _len;
        return unmanaged;
    }

    {{ _fns_decorators_all | indent }}
    {{ _fns_decorators_internal | indent }}
    internal Unmanaged AsUnmanaged(global::System.Collections.Generic.List<Action> releases)
    {
        __Borrow(releases);
        return new Unmanaged { _data = _data, _len = _len };
    }

    [CustomMarshaller(typeof({{ name }}), MarshalMode.Default, typeof(Marshaller))]
    private struct MarshallerMeta { }

    [StructLayout(LayoutKind.Sequential)]
    public struct Unmanaged
    {
        public IntPtr _data;
        public ulong _len;

        {{ _fns_decorators_all | indent(width = 8) }}
        {{ _fns_decorators_internal | indent(width = 8) }}
        internal {{ name }} ToManaged()
        {
            return {{ name }}.From(_data, _len);
        }
    }
}

{%- include "rust/pattern/slice/common_marshaller.cs" %}

/// Convenience extension to convert a <c>{{ element_type }}[]</c> array to a <see cref="{{ name }}"/>.
public static class {{ name }}Extensions
{
    /// Pins the array and wraps it as a <see cref="{{ name }}"/>. Call <see cref="{{ name }}.Dispose"/> when done.
    public static {{ name }} {{ method }}(this {{ element_type }}[] s) { return {{ name }}.From(s); }
}
