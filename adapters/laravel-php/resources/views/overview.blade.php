<x-astrolab::layout title="Overview" live>
    <x-astrolab::head title="Overview" :range="$range" :keep="$event === null ? [] : ['event' => $event]">
        @if ($event !== null)
            <a class="chip" href="?{{ http_build_query(['range' => $range->key]) }}">{{ $event }}<span aria-hidden="true">×</span><span class="hidden">Show every event</span></a>
        @endif
        <button type="button" class="live" data-live-toggle hidden>Pause updates</button>
    </x-astrolab::head>

    <div data-live-part>
        @if ($totals->status === 'empty' && $newest->status === 'empty' && $event === null)
            <section class="panel start">
                <h2>No events in the {{ strtolower($range->label()) }}</h2>
                <p>Record one where something happens in your application, such as a finished payment:</p>
                <pre>use Astrolab\Facades\Astrolab;

Astrolab::track('order_paid', ['amount' => 45075, 'user_id' => $user->id]);</pre>
                <p>It appears here within seconds. Money is in the smallest unit: 45075 is 450.75.</p>
            </section>
        @else
            <section class="panel glance">
                <x-astrolab::panel :panel="$totals" class="bare">
                    <dl class="figures">
                        <div><dt>Events</dt><dd>{{ $totals->data['events'] ?? '' }}</dd></div>
                        <div><dt>Users</dt><dd>{{ $totals->data['users'] ?? '' }}</dd></div>
                    </dl>
                </x-astrolab::panel>
                <x-astrolab::panel :panel="$activity" class="bare" :title="$range->bucket() === 'hour' ? 'Events per hour' : 'Events per day'">
                    <x-astrolab::result :data="$activity->data" />
                </x-astrolab::panel>
            </section>
        @endif

        @if ($problems !== null)
            @foreach ($problems->data['sources'] ?? [] as $found)
                <section class="panel log">
                    <div class="titled"><h2>Latest problems <small>{{ $found['label'] }}</small></h2><a href="{{ $found['all'] }}">See all errors</a></div>
                    <ul class="entries">
                        @foreach ($found['entries'] as $row)
                            <li><x-astrolab::entry :row="$row" /></li>
                        @endforeach
                    </ul>
                </section>
            @endforeach
            @if ($problems->status !== 'ok')
                <x-astrolab::panel :panel="$problems" title="Latest problems" empty="No errors in the application's log in this time range." />
            @endif
        @endif

        @if ($totals->status !== 'empty' || $newest->status !== 'empty' || $event !== null)
            <div class="two">
                <x-astrolab::panel :panel="$common" title="Most common events">
                    <x-astrolab::bars :bars="$common->data['bars'] ?? []" :link="fn ($name) => '?'.http_build_query(['range' => $range->key, 'event' => $name])" />
                </x-astrolab::panel>

                <x-astrolab::panel :panel="$newest" title="Newest events">
                    <ul class="newest">
                        @foreach ($newest->data['events'] ?? [] as $row)
                            <li><span>{{ $row['event'] }}@if ($row['count'] > 1) <small>{{ $row['count'] }} times</small>@endif</span><time title="{{ $row['at'] }}">{{ $row['ago'] }}</time></li>
                        @endforeach
                    </ul>
                </x-astrolab::panel>
            </div>
        @endif
        <p class="note">Times are in {{ $timezone }}.</p>
    </div>
</x-astrolab::layout>
