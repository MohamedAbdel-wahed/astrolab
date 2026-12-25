<x-astrolab::layout title="Overview" live full>
    <x-astrolab::head title="Overview" :range="$range" :keep="$event === null ? [] : ['event' => $event]">
        @if ($event !== null)
            <a class="chip" href="?{{ http_build_query(['range' => $range->key]) }}">{{ $event }}<span aria-hidden="true">×</span><span class="hidden">Show every event</span></a>
        @endif
        <button type="button" class="live" data-live-toggle hidden>Pause updates</button>
    </x-astrolab::head>

    <div data-live-part>
        @if ($problems !== null)
            @php($found = $problems->data)
            <section class="problems" aria-labelledby="problems">
                @if ($problems->status === 'error')
                    <x-astrolab::panel :panel="$problems" title="Problems" />
                @else
                    <h2 id="problems" class="headline">
                        @if (($found['errors'] ?? 0) > 0)
                            {{ $found['errors'] }} {{ $found['errors'] === 1 ? 'problem needs' : 'problems need' }} your attention
                        @elseif (($found['warnings'] ?? 0) > 0)
                            No errors, {{ $found['warnings'] }} {{ $found['warnings'] === 1 ? 'warning' : 'warnings' }} to look at
                        @elseif (($found['done'] ?? 0) > 0)
                            Nothing new to look at
                        @else
                            No problems in the {{ ($found['failed'] ?? []) === [] ? '' : 'logs that could be read, ' }}{{ strtolower($range->label()) }}
                        @endif
                    </h2>
                    @if (($found['failed'] ?? []) !== [])
                        <p class="meaning">Could not be read, so its problems are missing here: {{ implode(', ', $found['failed']) }}. <a href="{{ route('astrolab.health', absolute: false) }}">See why on the Health page</a></p>
                    @endif
                    <p class="lead">From your logs, {{ strtolower($range->label()) }}. The same problem is counted once.
                        @if (($found['done'] ?? 0) > 0) {{ $found['done'] }} marked as done {{ $found['done'] === 1 ? 'is' : 'are' }} left out. <a href="{{ $found['all'] }}">Show {{ $found['done'] === 1 ? 'it' : 'them' }}</a>. @endif
                        @if ($found['reached'] ?? null) Read back to {{ $found['reached'] }} only: choose a shorter range for all of it. @endif
                    </p>
                    @if (($found['cards'] ?? []) !== [])
                        <ul class="cards">
                            @foreach ($found['cards'] as $card)
                                <li class="line">
                                    <{{ $card['url'] === null ? 'div' : 'a' }} class="card k-{{ $card['slot'] }}" @if ($card['url'] !== null) href="{{ $card['url'] }}" @endif>
                                        <span class="times"><b>{{ $card['count'] }}</b>{{ $card['number'] === 1 ? 'time' : 'times' }}</span>
                                        <span class="about">
                                            <strong>{{ $card['text'] }}</strong>
                                            @if ($card['where'] !== '')<code>{{ $card['where'] }}</code>@endif
                                            <span class="when"><span title="{{ $card['at'] }}">{{ ucfirst(strtolower($card['level'])) }}, last seen {{ $card['last'] }}</span>@if ($card['today'] !== null)<em>{{ $card['today'] }} in the last 24 hours</em>@endif @if ($card['mark'] === 'again')<em class="again" title="It was marked as done, and happened again after that">Came back</em>@endif</span>
                                        </span>
                                    </{{ $card['url'] === null ? 'div' : 'a' }}>
                                    <x-astrolab::tick :mark="$card['mark']" :which="$card['which']" />
                                </li>
                            @endforeach
                        </ul>
                        <p class="more-problems"><a href="{{ $found['all'] }}">{{ $found['rest'] > 0 ? 'See '.$found['rest'].' more' : 'Open them in the log' }}</a></p>
                    @endif
                @endif
            </section>
        @endif

        <h2 class="part">Activity</h2>
        @if ($totals->status === 'empty' && $newest->status === 'empty' && $event === null)
            <section class="panel start">
                <h2>No events in the {{ strtolower($range->label()) }}</h2>
                <p>Record one where something happens in your application, such as a new user:</p>
                <pre>use Astrolab\Facades\Astrolab;

Astrolab::track('user_registered', ['user_id' => $user->id]);</pre>
                <p>The name is yours to choose. It appears here within seconds.</p>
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
