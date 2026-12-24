<x-astrolab::layout :title="\Astrolab\Dashboard\Format::label($name)" full>
    <p class="back"><a href="{{ route('astrolab.reports.index', ['range' => $range->key], false) }}">All reports</a></p>
    <x-astrolab::head :title="\Astrolab\Dashboard\Format::label($name)" :range="$range" />

    <div data-report>
    <x-astrolab::panel :panel="$panel" empty="This report found nothing in this time range. Check that the event names in it match the ones you track.">
        <x-astrolab::result :data="$panel->data" open />
    </x-astrolab::panel>
    @isset ($panel->data['timezone'])
        <p class="note" data-report-note>Times are in {{ $panel->data['timezone'] }}.</p>
    @endisset
    </div>
</x-astrolab::layout>
