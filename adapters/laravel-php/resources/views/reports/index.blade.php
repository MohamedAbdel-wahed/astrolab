<x-astrolab::layout title="Reports">
    <x-astrolab::head title="Reports" />

    @if ($reports->status === 'empty')
        <section class="panel start">
            <h2>No reports yet</h2>
            <p>A report is a question you want answered often, such as revenue per day. Create one:</p>
            <pre>php artisan astrolab:make-report DailyRevenue</pre>
            <p>Then open the new file in app/Reports and choose what it counts.</p>
        </section>
    @else
        <x-astrolab::panel :panel="$reports" class="bare">
            <ul class="list">
                @foreach ($reports->data['reports'] ?? [] as $name => $class)
                    <li><a href="{{ route('astrolab.reports.show', $name, false) }}"><x-astrolab::icon name="reports" class="h-reports" /><strong>{{ \Astrolab\Dashboard\Format::label($name) }}</strong><span>{{ $class }}</span></a></li>
                @endforeach
            </ul>
            @foreach ($reports->data['skipped'] ?? [] as $skipped)
                <p class="note">Left out: {{ $skipped }}</p>
            @endforeach
        </x-astrolab::panel>
    @endif
</x-astrolab::layout>
