{{-- One line of the list: the whole line is the link. --}}
@props(['row', 'grouped' => false])
@php($tag = $row['url'] === null ? 'div' : 'a')
<{{ $tag }} class="entry" @if ($row['url'] !== null) href="{{ $row['url'] }}" @endif>
    <time title="{{ $row['full'] }}">{{ $row['time'] }}</time>
    <span class="level {{ $row['tone'] }}">{{ $row['level'] }}</span>
    <span class="text">{{ $row['text'] }}@if ($row['more'])<span class="more" title="There is more in the entry"> …</span>@endif</span>
    @if ($grouped)
        <span class="side">{{ $row['count'] }} {{ $row['times'] }}<span class="since">, first {{ $row['first'] }}</span></span>
    @elseif ($row['details'] !== '')
        <span class="side">{{ $row['details'] }}</span>
    @endif
</{{ $tag }}>
