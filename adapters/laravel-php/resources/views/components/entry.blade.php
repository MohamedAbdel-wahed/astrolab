{{-- One line of the list: the whole line is the link. --}}
@props(['row', 'grouped' => false])
@php($tag = $row['url'] === null ? 'div' : 'a')
<{{ $tag }} class="entry {{ $row['tone'] }} k-{{ $row['slot'] }}" @if ($row['url'] !== null) href="{{ $row['url'] }}" @endif>
    <time title="{{ $row['full'] }}">{{ $row['time'] }}</time>
    <span class="level">{{ $row['level'] }}</span>
    <span class="text">{{ $row['text'] }}@if ($row['more'])<span class="more" title="There is more in the entry"> …</span>@endif</span>
    @if ($grouped)
        <span class="side-note"><b>{{ $row['count'] }} {{ $row['times'] }}</b><span class="since">, first {{ $row['first'] }}</span>@if ($row['mark'] === 'again') <em class="again">Came back</em>@endif</span>
    @elseif ($row['details'] !== '')
        <span class="side-note">{{ $row['details'] }}</span>
    @endif
</{{ $tag }}>
