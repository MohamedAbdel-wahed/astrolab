<x-astrolab::layout title="Nginx errors">
    <x-astrolab::head title="Nginx errors" />
    <ol class="steps">
        @if ($found === null)
            <x-astrolab::command run="php artisan astrolab:nginx /var/log/nginx/error.log">Shows this nginx error log here. Put in the path of yours</x-astrolab::command>
        @else
            <x-astrolab::command run="php artisan astrolab:nginx">Finds your nginx error log, asks you if it is the right one, then shows its errors here</x-astrolab::command>
            @if ($missing !== null)
                <x-astrolab::allow :missing="$missing" />
            @endif
        @endif
    </ol>
</x-astrolab::layout>
