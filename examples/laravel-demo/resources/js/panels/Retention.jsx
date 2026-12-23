export default function Retention({ offsets, cohorts }) {
    const highest = Math.max(...cohorts.flatMap((c) => c.cells.map((cell) => cell.rate ?? 0)), 0.01);

    return (
        <div className="scroll">
            <table className="retention">
                <thead>
                    <tr>
                        <th scope="col">Week of</th>
                        <th scope="col">New</th>
                        {offsets.map((offset) => (
                            <th scope="col" key={offset}>
                                Day {offset}
                            </th>
                        ))}
                    </tr>
                </thead>
                <tbody>
                    {cohorts.map((cohort) => (
                        <tr key={cohort.week}>
                            <th scope="row">{cohort.week.slice(5)}</th>
                            <td title={cohort.size ? undefined : 'Not enough time has passed'}>{cohort.size || '–'}</td>
                            {offsets.map((offset) => {
                                const cell = cohort.cells.find((c) => c.offset === offset);
                                if (!cell || cell.censored || cell.rate === null) {
                                    return (
                                        <td key={offset} className="later" title="Not enough time has passed">
                                            –
                                        </td>
                                    );
                                }
                                return (
                                    <td key={offset} style={{ '--heat': (cell.rate / highest) * 0.4 }} className="heat">
                                        {Math.round(cell.rate * 100)}%
                                    </td>
                                );
                            })}
                        </tr>
                    ))}
                </tbody>
            </table>
        </div>
    );
}
