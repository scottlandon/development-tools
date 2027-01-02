# Weathervane

A made-up weather station, here to show what **mdview** does with *ordinary markdown*.
Its readings are invented, and so is [its website](https://example.com/weathervane).

## Readings

| Station  | Wind    | Temperature | Sky    |
|:---------|:-------:|------------:|:-------|
| Harbour  | 12 kn W |     14.2 °C | Clear  |
| Hilltop  | 21 kn SW|     10.8 °C | Cloudy |
| Orchard  |  4 kn N |     15.5 °C | Mist   |

> Gusts above 30 knots raise an alert. The hilltop sensor reports them first.

## Reading a sensor

```rust
/// The mean of the readings, or nothing if there are none.
fn mean(readings: &[f64]) -> Option<f64> {
    let count = u32::try_from(readings.len()).ok()?;
    (count > 0).then(|| readings.iter().sum::<f64>() / f64::from(count))
}
```

Run it with `weathervane --station hilltop`.

## Maintenance

- [x] Level the rain gauge
- [x] Replace the anemometer bearing
- [ ] Repaint the sensor housing
  1. Sand it down
  2. Two coats of white

## Alerts

An alert names the station, the reading and the time. Stations keep their own
readings for a week, so a missed alert can be looked up afterwards.
