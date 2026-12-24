<x-astrolab::layout :title="\Astrolab\Dashboard\Format::label($name)">
    <p class="back"><a href="{{ route('astrolab.reports.index', absolute: false) }}">All reports</a></p>
    <x-astrolab::head :title="\Astrolab\Dashboard\Format::label($name)" :range="$range" />

    <x-astrolab::panel :panel="$panel" empty="This report found nothing in this time range. Check that the event names in it match the ones you track.">
        <x-astrolab::result :data="$panel->data" open />
    </x-astrolab::panel>
    @isset ($panel->data['timezone'])
        <p class="note">Times are in {{ $panel->data['timezone'] }}.</p>
    @endisset
</x-astrolab::layout>
